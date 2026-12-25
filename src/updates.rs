//! Looks for package updates on Arch Linux. It never installs anything.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant, SystemTime},
};

use chrono::{DateTime, Local};

const INTERVAL: Duration = Duration::from_secs(60 * 60);
/// How soon to try again, such as when the network was not ready yet.
const RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// How often to look whether packages were installed.
const WATCH_INTERVAL: Duration = Duration::from_secs(5);
const INSTALLED: &str = "/var/lib/pacman/local";
/// Exists while packages are being installed.
const LOCK: &str = "/var/lib/pacman/db.lck";
/// The first one that is installed tells about packages from the AUR.
const AUR_HELPERS: [&str; 2] = ["paru", "yay"];
/// The exit code of `checkupdates` if everything is up to date.
const NO_UPDATES: i32 = 2;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Package {
    pub(crate) name: String,
    pub(crate) installed: String,
    pub(crate) available: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Updates {
    pub(crate) official: Vec<Package>,
    pub(crate) aur: Vec<Package>,
    pub(crate) is_checking: bool,
    /// When the last check succeeded.
    pub(crate) checked: Option<DateTime<Local>>,
    pub(crate) problem: Option<&'static str>,
}

impl Updates {
    pub(crate) fn count(&self) -> usize {
        self.official.len() + self.aur.len()
    }
}

/// Checks now, regularly, after packages were installed, and whenever the returned sender asks
/// for it. Publishes nothing on systems without `checkupdates`.
pub(crate) fn start(publish: impl Fn(Updates) -> bool + Send + 'static) -> io::Result<Sender<()>> {
    let (sender, requests) = mpsc::channel();
    if !is_supported() {
        return Ok(sender);
    }
    thread::Builder::new()
        .name("updates".into())
        .spawn(move || {
            let mut updates = Updates::default();
            loop {
                let before = installation_time();
                updates.is_checking = true;
                if !publish(updates.clone()) {
                    return;
                }
                if let Err(error) = check(&mut updates) {
                    eprintln!("rillway: could not look for updates: {error}");
                }
                updates.is_checking = false;
                if !publish(updates.clone()) {
                    return;
                }
                let interval = if updates.problem.is_some() {
                    RETRY_INTERVAL
                } else {
                    INTERVAL
                };
                let next = Instant::now() + interval;
                loop {
                    match requests.recv_timeout(WATCH_INTERVAL) {
                        Ok(()) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => {
                            let was_installed =
                                installation_time() != before && !Path::new(LOCK).exists();
                            if was_installed || Instant::now() >= next {
                                break;
                            }
                        }
                    }
                }
                // Several clicks only need one check.
                while requests.try_recv().is_ok() {}
            }
        })?;
    Ok(sender)
}

fn is_supported() -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|path| path.join("checkupdates").is_file()))
}

fn installation_time() -> Option<SystemTime> {
    fs::metadata(INSTALLED).ok()?.modified().ok()
}

/// Keeps the previous packages of a source that cannot be reached.
fn check(updates: &mut Updates) -> io::Result<()> {
    updates.problem = Some("COULD NOT REACH THE PACKAGE SERVERS");
    updates.official = read_official(&run(Command::new("checkupdates")
        .arg("--nocolor")
        // Other programs that check at the same time would lock the default one.
        .env("CHECKUPDATES_DB", database()?))?)?;
    updates.problem = Some("COULD NOT REACH THE AUR");
    for helper in AUR_HELPERS {
        match run(Command::new(helper).arg("-Qua")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            output => {
                updates.aur = read_aur(&output?)?;
                break;
            }
        }
    }
    updates.problem = None;
    updates.checked = Some(Local::now());
    Ok(())
}

/// A copy of the package lists, so that the ones of the system stay as they are.
fn database() -> io::Result<PathBuf> {
    let cache = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".cache")))
        .ok_or_else(|| io::Error::other("HOME is not set"))?;
    let directory = cache.join("rillway/packages");
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

fn run(command: &mut Command) -> io::Result<Output> {
    command.env("LC_ALL", "C").stdin(Stdio::null()).output()
}

fn read_official(output: &Output) -> io::Result<Vec<Package>> {
    if output.status.success() {
        Ok(parse(&output.stdout))
    } else if output.status.code() == Some(NO_UPDATES) {
        Ok(Vec::new())
    } else {
        Err(failure(output))
    }
}

/// The helpers also fail if there is nothing to update, so only their message tells.
fn read_aur(output: &Output) -> io::Result<Vec<Package>> {
    let has_error = String::from_utf8_lossy(&output.stderr)
        .lines()
        .any(|line| line.trim_start().starts_with("error"));
    if !output.status.success() && has_error {
        return Err(failure(output));
    }
    Ok(parse(&output.stdout))
}

fn failure(output: &Output) -> io::Error {
    let message = String::from_utf8_lossy(&output.stderr);
    io::Error::other(format!("{} ({})", message.trim(), output.status))
}

/// Reads lines such as `linux 6.1-1 -> 6.2-1`. Ignored packages have a note at the end.
fn parse(output: &[u8]) -> Vec<Package> {
    String::from_utf8_lossy(output)
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            let [name, installed, "->", available] = parts[..] else {
                return None;
            };
            Some(Package {
                name: name.into(),
                installed: installed.into(),
                available: available.into(),
            })
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{os::unix::process::ExitStatusExt, process::ExitStatus};

    use super::*;

    pub(crate) fn package(name: &str) -> Package {
        Package {
            name: name.into(),
            installed: "1.0-1".into(),
            available: "1.1-1".into(),
        }
    }

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    #[test]
    fn packages_are_read_without_ignored_ones() {
        let text =
            "one 1.0-1 -> 1.1-1\n\ntwo 1.0-1 -> 1.1-1 [ignored]\n:: note\n  three 1.0-1 -> 1.1-1\n";
        assert_eq!(parse(text.as_bytes()), [package("one"), package("three")]);
    }

    #[test]
    fn failures_differ_from_being_up_to_date() -> io::Result<()> {
        let line = "one 1.0-1 -> 1.1-1\n";
        assert_eq!(read_official(&output(0, line, ""))?, [package("one")]);
        assert_eq!(read_official(&output(2, "", ""))?, []);
        assert!(read_official(&output(1, "", "==> ERROR: Cannot fetch updates")).is_err());

        assert_eq!(read_aur(&output(0, line, ""))?, [package("one")]);
        assert_eq!(read_aur(&output(1, "", ""))?, []);
        assert_eq!(read_aur(&output(1, "", "warning: not in the AUR: x"))?, []);
        assert!(read_aur(&output(1, "", "error: could not connect")).is_err());
        Ok(())
    }
}
