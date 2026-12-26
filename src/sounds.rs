//! Plays the sounds of the lock screen through `pw-play`.

use std::{
    fs::File,
    io::{self, Seek, Write},
    os::fd::FromRawFd,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::Duration,
};

use crate::config::{Lock, SoundStyle};

/// How often a preview checks whether it is over.
const PREVIEW_STEP: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Sound {
    Lock,
    Unlock,
}

impl Sound {
    /// Created by `scripts/make-sounds.py`.
    fn file(self, style: SoundStyle) -> &'static [u8] {
        match (style, self) {
            (SoundStyle::Latch, Self::Lock) => include_bytes!("../sounds/latch-lock.flac"),
            (SoundStyle::Latch, Self::Unlock) => include_bytes!("../sounds/latch-unlock.flac"),
            (SoundStyle::Notes, Self::Lock) => include_bytes!("../sounds/notes-lock.flac"),
            (SoundStyle::Notes, Self::Unlock) => include_bytes!("../sounds/notes-unlock.flac"),
            (SoundStyle::Power, Self::Lock) => include_bytes!("../sounds/power-lock.flac"),
            (SoundStyle::Power, Self::Unlock) => include_bytes!("../sounds/power-unlock.flac"),
            (SoundStyle::Servo, Self::Lock) => include_bytes!("../sounds/servo-lock.flac"),
            (SoundStyle::Servo, Self::Unlock) => include_bytes!("../sounds/servo-unlock.flac"),
            (SoundStyle::Glass, Self::Lock) => include_bytes!("../sounds/glass-lock.flac"),
            (SoundStyle::Glass, Self::Unlock) => include_bytes!("../sounds/glass-unlock.flac"),
            (SoundStyle::Pulse, Self::Lock) => include_bytes!("../sounds/pulse-lock.flac"),
            (SoundStyle::Pulse, Self::Unlock) => include_bytes!("../sounds/pulse-unlock.flac"),
            (SoundStyle::Hologram, Self::Lock) => include_bytes!("../sounds/hologram-lock.flac"),
            (SoundStyle::Hologram, Self::Unlock) => {
                include_bytes!("../sounds/hologram-unlock.flac")
            }
            (SoundStyle::Neon, Self::Lock) => include_bytes!("../sounds/neon-lock.flac"),
            (SoundStyle::Neon, Self::Unlock) => include_bytes!("../sounds/neon-unlock.flac"),
            (SoundStyle::Hacked, Self::Lock) => include_bytes!("../sounds/hacked-lock.flac"),
            (SoundStyle::Hacked, Self::Unlock) => include_bytes!("../sounds/hacked-unlock.flac"),
            (SoundStyle::Street, Self::Lock) => include_bytes!("../sounds/street-lock.flac"),
            (SoundStyle::Street, Self::Unlock) => include_bytes!("../sounds/street-unlock.flac"),
        }
    }
}

/// Does not wait for the end, and the sound goes on if this process ends.
pub(crate) fn play(sound: Sound, settings: &Lock) {
    if !is_audible(settings) {
        return;
    }
    let (style, volume) = (settings.sound_style, settings.sound_volume);
    in_background(move || {
        let status = start_player(sound, style, volume)?.wait()?;
        check(status)
    });
}

/// Plays all of them one after the other. Starts again if that is happening already.
pub(crate) fn preview(settings: &Lock) {
    /// Changes with each preview, which ends the one before.
    static CURRENT: AtomicU32 = AtomicU32::new(0);

    if !is_audible(settings) {
        return;
    }
    let (style, volume) = (settings.sound_style, settings.sound_volume);
    let number = CURRENT.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    in_background(move || {
        for sound in [Sound::Lock, Sound::Unlock] {
            let mut player = start_player(sound, style, volume)?;
            let status = loop {
                if let Some(status) = player.try_wait()? {
                    break status;
                }
                if CURRENT.load(Ordering::Relaxed) != number {
                    player.kill()?;
                    player.wait()?;
                    return Ok(());
                }
                thread::sleep(PREVIEW_STEP);
            };
            check(status)?;
        }
        Ok(())
    });
}

pub(crate) fn is_audible(settings: &Lock) -> bool {
    settings.sounds && settings.sound_volume > 0.0
}

fn in_background(work: impl FnOnce() -> io::Result<()> + Send + 'static) {
    let report = |error| eprintln!("rillway: could not play a sound with pw-play: {error}");
    let result = thread::Builder::new().name("sound".into()).spawn(move || {
        if let Err(error) = work() {
            report(error);
        }
    });
    if let Err(error) = result {
        report(error);
    }
}

fn start_player(sound: Sound, style: SoundStyle, volume: f32) -> io::Result<Child> {
    Command::new("pw-play")
        .args(["--media-role", "Notification", "--latency", "20ms"])
        .arg("--volume")
        .arg(volume.min(1.0).to_string())
        .arg("-")
        .stdin(open(sound.file(style))?)
        .stdout(Stdio::null())
        .spawn()
}

fn check(status: ExitStatus) -> io::Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(status.to_string()))
    }
}

/// Returns a file that only exists in the memory. Unlike a pipe, it stays complete for the
/// player if this process ends first, which the lock screen does.
fn open(contents: &[u8]) -> io::Result<File> {
    // SAFETY: The name is a valid string that ends with a zero.
    let descriptor = unsafe { libc::memfd_create(c"rillway-sound".as_ptr(), libc::MFD_CLOEXEC) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The descriptor was just created, and nothing else owns it.
    let mut file = unsafe { File::from_raw_fd(descriptor) };
    file.write_all(contents)?;
    file.rewind()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    #[test]
    fn players_get_the_whole_file() -> io::Result<()> {
        for style in SoundStyle::ALL {
            for sound in [Sound::Lock, Sound::Unlock] {
                let mut contents = Vec::new();
                open(sound.file(style))?.read_to_end(&mut contents)?;
                assert!(contents.starts_with(b"fLaC"));
                assert_eq!(contents, sound.file(style));
            }
        }
        Ok(())
    }

    #[test]
    fn muting_keeps_the_volume() {
        let mut settings = Lock::default();
        assert!(is_audible(&settings));
        settings.sounds = false;
        assert!(!is_audible(&settings));
        assert!(settings.sound_volume > 0.0);
        settings.sounds = true;
        settings.sound_volume = 0.0;
        assert!(!is_audible(&settings));
    }
}
