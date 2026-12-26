//! Locks the screen when `loginctl` or the bar's button asks for it, and before the computer
//! sleeps.

use std::{
    env, io,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::{
    config::{self, Config},
    launcher,
    logind::{Session, Signal},
};

/// logind only waits for five seconds.
const LOCK_TIMEOUT: Duration = Duration::from_secs(4);
const LOCK_POLL: Duration = Duration::from_millis(40);

/// Works in the background for as long as Rillway runs.
pub(crate) fn start() -> io::Result<()> {
    thread::Builder::new().name("lock".into()).spawn(|| {
        if let Err(error) = watch() {
            eprintln!("rillway: the screen is not locked automatically: {error}");
        }
    })?;
    Ok(())
}

fn watch() -> zbus::Result<()> {
    let session = Session::find()?;
    let signals = session.signals()?;
    let locker = Locker::default();
    // Whatever locked it may have been stopped together with the previous bar. Nothing happens
    // if it is still there.
    if session.is_locked()? {
        locker.lock();
    }
    let delay = || {
        session
            .delay_sleep()
            .inspect_err(|error| eprintln!("rillway: could not delay sleeping: {error}"))
            .ok()
    };
    let mut inhibitor = delay();
    for signal in signals {
        match signal {
            Signal::Lock => locker.lock(),
            Signal::Sleep => {
                if locks_before_sleep() {
                    locker.lock();
                    wait_until_locked(&session);
                }
                // Lets the computer sleep.
                inhibitor = None;
            }
            Signal::Wake => inhibitor = delay(),
            // The lock screen handles it on its own.
            Signal::Unlock => {}
        }
    }
    drop(inhibitor);
    Ok(())
}

fn locks_before_sleep() -> bool {
    config::config_home().is_none_or(|directory| {
        Config::load(directory.join("rillway"))
            .settings()
            .lock
            .before_sleep
    })
}

fn wait_until_locked(session: &Session) {
    let start = Instant::now();
    while start.elapsed() < LOCK_TIMEOUT {
        match session.is_locked() {
            Ok(true) => return,
            Ok(false) => thread::sleep(LOCK_POLL),
            Err(error) => {
                eprintln!("rillway: could not wait for the lock screen: {error}");
                return;
            }
        }
    }
    eprintln!("rillway: the computer sleeps although the screen is not locked yet");
}

#[derive(Default)]
struct Locker {
    is_running: Arc<AtomicBool>,
}

impl Locker {
    /// Starts the lock screen as a process of its own, which outlives the bar.
    fn lock(&self) {
        if self.is_running.swap(true, Ordering::AcqRel) {
            return;
        }
        let is_running = self.is_running.clone();
        let result = thread::Builder::new().name("locker".into()).spawn({
            let is_running = is_running.clone();
            move || {
                if let Err(error) = run_locker() {
                    eprintln!("rillway: could not lock the screen: {error}");
                }
                is_running.store(false, Ordering::Release);
            }
        });
        if let Err(error) = result {
            eprintln!("rillway: could not lock the screen: {error}");
            is_running.store(false, Ordering::Release);
        }
    }
}

/// Returns after the screen was unlocked.
fn run_locker() -> io::Result<()> {
    let program = own_program()?;
    // In a scope of its own, the lock screen stays when the service of the bar is stopped.
    // Without systemd, it has to work anyway.
    let mut result = Err(io::Error::other("there is no way to start it"));
    for scope in [launcher::scope("--slice=session.slice"), Vec::new()] {
        let mut command = match scope.split_first() {
            Some((first, rest)) => {
                let mut command = Command::new(first);
                command.args(rest).arg(&program);
                command
            }
            None => Command::new(&program),
        };
        // Ctrl+C in Rillway's terminal must not reach it.
        let status = command
            .arg("lock")
            .stdin(Stdio::null())
            .process_group(0)
            .status();
        result = match status {
            Ok(status) if status.success() => return Ok(()),
            Ok(status) => Err(io::Error::other(format!("it stopped with {status}"))),
            Err(error) => Err(error),
        };
    }
    result
}

/// The path of this program, also after an update has replaced the file.
pub(crate) fn own_program() -> io::Result<PathBuf> {
    let path = env::current_exe()?;
    if path.exists() {
        return Ok(path);
    }
    Ok(path
        .to_str()
        .and_then(|path| path.strip_suffix(" (deleted)"))
        .map_or(path.clone(), PathBuf::from))
}
