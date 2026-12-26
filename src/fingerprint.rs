//! Recognizes the fingers of the user with `fprintd`.

use std::{
    io,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

use zbus::{Connection, ObjectPath, OwnedObjectPath, fdo};

use crate::bus;

const SERVICE: &str = "net.reactivated.Fprint";
const MANAGER: &str = "net.reactivated.Fprint.Manager";
const MANAGER_PATH: ObjectPath<'static> =
    ObjectPath::from_static_str_unchecked("/net/reactivated/Fprint/Manager");
const DEVICE: &str = "net.reactivated.Fprint.Device";
/// Some readers need a while until they are ready.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How many wrong fingers are accepted until only the password counts.
const MAX_ATTEMPTS: u32 = 5;
/// For readers that are busy, or not back yet after the computer slept.
const RETRY_TIME: Duration = Duration::from_secs(2);
const MAX_RETRIES: u32 = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Finger {
    /// There is no reader, or no finger was enrolled.
    #[default]
    Absent,
    Waiting,
    /// The finger could not be read. Contains what to do.
    Unclear(&'static str),
    Wrong,
    /// There were too many wrong fingers.
    Blocked,
    Accepted,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    /// Contains the reader, the result, and whether it has stopped reading.
    Status(OwnedObjectPath, String, bool),
    Sleep,
    Wake,
}

/// What a result of `fprintd` means.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Match,
    NoMatch,
    Unclear(&'static str),
    /// The reader does not work anymore.
    Broken,
}

impl Outcome {
    /// Nothing that is unknown may count as a match.
    fn read(result: &str) -> Self {
        match result {
            "verify-match" => Self::Match,
            "verify-no-match" => Self::NoMatch,
            "verify-retry-scan" => Self::Unclear("SCAN AGAIN"),
            "verify-swipe-too-short" => Self::Unclear("SWIPE FURTHER"),
            "verify-too-fast" => Self::Unclear("SWIPE SLOWER"),
            "verify-finger-not-centered" => Self::Unclear("CENTER YOUR FINGER"),
            "verify-remove-and-retry" => Self::Unclear("LIFT AND TRY AGAIN"),
            _ => Self::Broken,
        }
    }
}

/// Waits for a finger in the background. The result has to be told when the computer sleeps,
/// because readers forget then what they were doing.
pub(crate) fn start(
    publish: impl Fn(Finger) -> bool + Send + 'static,
) -> io::Result<Sender<Event>> {
    let (sender, events) = mpsc::channel();
    let results = sender.clone();
    thread::Builder::new()
        .name("fingerprint".into())
        .spawn(move || {
            if let Err(error) = run(&events, results, publish) {
                eprintln!("rillway: fingerprints are not read: {error}");
            }
        })?;
    Ok(sender)
}

fn run(
    events: &Receiver<Event>,
    results: Sender<Event>,
    publish: impl Fn(Finger) -> bool,
) -> zbus::Result<()> {
    let connection = bus::connect(TIMEOUT)?;
    let signals = bus::signals(
        &connection,
        SERVICE,
        &[format!(
            "type='signal',sender='{SERVICE}',interface='{DEVICE}',member='VerifyStatus'"
        )],
    )?;
    let forward = move || {
        for signal in signals {
            let header = signal.header();
            let is_status = header.interface().is_some_and(|name| name == DEVICE)
                && header.member().is_some_and(|name| name == "VerifyStatus");
            let (true, Some(path)) = (is_status, header.path()) else {
                continue;
            };
            let Ok((result, is_done)) = signal.body().deserialize::<(String, bool)>() else {
                continue;
            };
            let event = Event::Status(path.to_owned().into(), result, is_done);
            if results.send(event).is_err() {
                return;
            }
        }
    };
    thread::Builder::new()
        .name("fingers".into())
        .spawn(forward)
        .map_err(|error| zbus::Error::InputOutput(error.into()))?;
    watch(events, || Reader::open(&connection), publish);
    Ok(())
}

/// Why there is no reader.
#[derive(Debug)]
enum Problem {
    /// There is none, or none that knows the user.
    Missing,
    Failed(zbus::Error),
}

impl From<zbus::Error> for Problem {
    fn from(error: zbus::Error) -> Self {
        let is_missing = match &error {
            zbus::Error::MethodError(name, ..) => matches!(
                name.as_str(),
                "net.reactivated.Fprint.Error.NoSuchDevice"
                    | "net.reactivated.Fprint.Error.NoEnrolledPrints"
            ),
            // The errors of the bus itself have their own type.
            zbus::Error::FDO(error) => matches!(**error, fdo::Error::ServiceUnknown(_)),
            _ => false,
        };
        if is_missing {
            Self::Missing
        } else {
            Self::Failed(error)
        }
    }
}

/// A reader that is waiting for a finger. Dropping it makes it available for others.
trait Scanner {
    fn is(&self, path: &OwnedObjectPath) -> bool;

    /// Waits for the next finger, after the reader has stopped.
    fn restart(&self) -> Result<(), Problem>;
}

/// Returns as soon as fingers do not matter anymore.
fn watch<S: Scanner>(
    events: &Receiver<Event>,
    open: impl Fn() -> Result<S, Problem>,
    publish: impl Fn(Finger) -> bool,
) {
    let mut attempts = 0;
    let mut retries = MAX_RETRIES;
    let mut scanner: Option<S> = None;
    let mut is_asleep = false;
    loop {
        if scanner.is_none() && retries > 0 && !is_asleep {
            retries -= 1;
            match open() {
                Ok(opened) => {
                    scanner = Some(opened);
                    if !publish(Finger::Waiting) {
                        return;
                    }
                }
                Err(Problem::Missing) => retries = 0,
                Err(Problem::Failed(error)) => {
                    eprintln!("rillway: the fingerprint reader is unavailable: {error}");
                }
            }
        }
        let is_retrying = scanner.is_none() && retries > 0 && !is_asleep;
        let event = if is_retrying {
            events.recv_timeout(RETRY_TIME)
        } else {
            events.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        let (result, is_done) = match event {
            Ok(Event::Status(path, result, is_done))
                if scanner.as_ref().is_some_and(|scanner| scanner.is(&path)) =>
            {
                (result, is_done)
            }
            Ok(Event::Status(..)) | Err(RecvTimeoutError::Timeout) => continue,
            Ok(Event::Sleep) => {
                is_asleep = true;
                scanner = None;
                continue;
            }
            Ok(Event::Wake) => {
                is_asleep = false;
                scanner = None;
                retries = MAX_RETRIES;
                if !publish(Finger::Absent) {
                    return;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let finger = match Outcome::read(&result) {
            Outcome::Match => {
                publish(Finger::Accepted);
                return;
            }
            Outcome::NoMatch => {
                attempts += 1;
                if attempts == MAX_ATTEMPTS {
                    publish(Finger::Blocked);
                    return;
                }
                Finger::Wrong
            }
            Outcome::Unclear(hint) => Finger::Unclear(hint),
            Outcome::Broken => {
                scanner = None;
                Finger::Absent
            }
        };
        if !publish(finger) {
            return;
        }
        if is_done && let Some(Err(problem)) = scanner.as_ref().map(Scanner::restart) {
            eprintln!("rillway: the fingerprint reader has stopped: {problem:?}");
            scanner = None;
            if !publish(Finger::Absent) {
                return;
            }
        }
    }
}

struct Reader {
    connection: Connection,
    path: OwnedObjectPath,
}

impl Reader {
    fn open(connection: &Connection) -> Result<Self, Problem> {
        let path: OwnedObjectPath = bus::call(
            connection,
            SERVICE,
            &MANAGER_PATH,
            MANAGER,
            "GetDefaultDevice",
            &(),
        )?;
        let device = |method: &str| -> zbus::Result<()> {
            // Without a name, it is the user who asks.
            bus::call(connection, SERVICE, &path, DEVICE, method, &("",))
        };
        let fingers: Vec<String> = bus::call(
            connection,
            SERVICE,
            &path,
            DEVICE,
            "ListEnrolledFingers",
            &("",),
        )?;
        if fingers.is_empty() {
            return Err(Problem::Missing);
        }
        device("Claim")?;
        // From here on, dropping it releases the reader.
        let reader = Self {
            connection: connection.clone(),
            path: path.clone(),
        };
        reader.begin()?;
        Ok(reader)
    }

    fn begin(&self) -> zbus::Result<()> {
        bus::call(
            &self.connection,
            SERVICE,
            &self.path,
            DEVICE,
            "VerifyStart",
            &("any",),
        )
    }

    fn end(&self, method: &str) -> zbus::Result<()> {
        bus::call(&self.connection, SERVICE, &self.path, DEVICE, method, &())
    }
}

impl Scanner for Reader {
    fn is(&self, path: &OwnedObjectPath) -> bool {
        self.path == *path
    }

    fn restart(&self) -> Result<(), Problem> {
        self.end("VerifyStop")?;
        Ok(self.begin()?)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // Both fail if the reader is gone, which leaves nothing to do.
        let _ = self.end("VerifyStop");
        let _ = self.end("Release");
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use zbus::Message;

    use super::*;

    const PATH: &str = "/net/reactivated/Fprint/Device/0";

    struct Fake<'a>(&'a Cell<u32>);

    impl Scanner for Fake<'_> {
        fn is(&self, path: &OwnedObjectPath) -> bool {
            path.as_str() == PATH
        }

        fn restart(&self) -> Result<(), Problem> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
    }

    #[test]
    fn missing_readers_are_no_failure() -> zbus::Result<()> {
        let is_missing = |name: &str| -> zbus::Result<bool> {
            let call = Message::method_call(PATH, "Claim").build(&())?;
            let reply = Message::error(&call.header(), name).build(&("Some reason",))?;
            Ok(matches!(zbus::Error::from(reply).into(), Problem::Missing))
        };
        assert!(is_missing("net.reactivated.Fprint.Error.NoSuchDevice")?);
        assert!(is_missing("net.reactivated.Fprint.Error.NoEnrolledPrints")?);
        assert!(is_missing("org.freedesktop.DBus.Error.ServiceUnknown")?);
        assert!(!is_missing("net.reactivated.Fprint.Error.AlreadyInUse")?);
        assert!(!is_missing("org.freedesktop.DBus.Error.NoReply")?);
        Ok(())
    }

    /// Returns what was published, how often the reader was opened, and how often it was
    /// started again.
    fn play(events: Vec<Event>, is_missing: bool) -> (Vec<Finger>, u32, u32) {
        let (sender, receiver) = mpsc::channel();
        for event in events {
            sender.send(event).unwrap();
        }
        drop(sender);
        let published = RefCell::new(Vec::new());
        let (opened, restarted) = (Cell::new(0), Cell::new(0));
        let open = || {
            opened.set(opened.get() + 1);
            if is_missing {
                Err(Problem::Missing)
            } else {
                Ok(Fake(&restarted))
            }
        };
        watch(&receiver, open, |finger| {
            published.borrow_mut().push(finger);
            true
        });
        (published.into_inner(), opened.get(), restarted.get())
    }

    fn status(result: &str, is_done: bool) -> Event {
        status_of(PATH, result, is_done)
    }

    fn status_of(path: &str, result: &str, is_done: bool) -> Event {
        Event::Status(path.try_into().unwrap(), result.into(), is_done)
    }

    #[test]
    fn the_right_finger_is_accepted() {
        let events = vec![
            status("verify-swipe-too-short", false),
            status("verify-no-match", true),
            status("verify-match", true),
            status("verify-no-match", true),
        ];
        let expected = vec![
            Finger::Waiting,
            Finger::Unclear("SWIPE FURTHER"),
            Finger::Wrong,
            Finger::Accepted,
        ];
        assert_eq!(play(events, false), (expected, 1, 1));
    }

    #[test]
    fn too_many_wrong_fingers_end_it() {
        let mut events: Vec<Event> = (0..MAX_ATTEMPTS)
            .map(|_| status("verify-no-match", true))
            .collect();
        // Sleeping does not give anybody more attempts.
        events.insert(2, Event::Sleep);
        events.insert(3, Event::Wake);
        events.push(status("verify-match", true));
        let (published, ..) = play(events, false);
        assert_eq!(published.last(), Some(&Finger::Blocked));
        assert!(!published.contains(&Finger::Accepted));
    }

    #[test]
    fn only_the_opened_reader_counts() {
        let other = || status_of("/net/reactivated/Fprint/Device/1", "verify-match", true);
        assert_eq!(play(vec![other()], false).0, [Finger::Waiting]);
        // Neither does a reader that is not in use.
        let match_event = status("verify-match", true);
        assert_eq!(play(vec![match_event], true).0, []);
        let asleep = vec![Event::Sleep, status("verify-match", true)];
        assert_eq!(play(asleep, false).0, [Finger::Waiting]);
    }

    #[test]
    fn readers_are_opened_again_after_sleeping() {
        let (published, opened, _) = play(vec![Event::Sleep, Event::Wake], false);
        assert_eq!(
            published,
            [Finger::Waiting, Finger::Absent, Finger::Waiting]
        );
        assert_eq!(opened, 2);
        // Without a reader, there is nothing to wait for.
        assert_eq!(play(vec![Event::Wake], true).1, 2);
    }

    #[test]
    fn unknown_results_are_no_match() {
        for result in ["", "verify-matched", "VERIFY-MATCH", "verify-disconnected"] {
            assert_eq!(Outcome::read(result), Outcome::Broken);
        }
    }
}
