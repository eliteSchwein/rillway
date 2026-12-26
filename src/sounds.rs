//! Plays the sounds of the lock screen through `pw-play`.

use std::{
    fs::File,
    io::{self, Seek, Write},
    os::fd::FromRawFd,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Sound {
    Lock,
    Unlock,
}

impl Sound {
    /// Created by `scripts/make-sounds.py`.
    fn file(self) -> &'static [u8] {
        match self {
            Self::Lock => include_bytes!("../sounds/lock.flac"),
            Self::Unlock => include_bytes!("../sounds/unlock.flac"),
        }
    }
}

/// Does not wait for the end, and goes on if this process ends. The volume is from 0 to 1.
pub(crate) fn play(sound: Sound, volume: f32) {
    if volume > 0.0 {
        in_background(move || play_all(&[sound], volume));
    }
}

/// Plays all of them one after the other, unless that is happening already.
pub(crate) fn preview(volume: f32) {
    static IS_PLAYING: AtomicBool = AtomicBool::new(false);

    if volume > 0.0 && !IS_PLAYING.swap(true, Ordering::AcqRel) {
        let is_started = in_background(move || {
            play_all(&[Sound::Lock, Sound::Unlock], volume);
            IS_PLAYING.store(false, Ordering::Release);
        });
        if !is_started {
            IS_PLAYING.store(false, Ordering::Release);
        }
    }
}

fn in_background(work: impl FnOnce() + Send + 'static) -> bool {
    let result = thread::Builder::new().name("sound".into()).spawn(work);
    if let Err(error) = &result {
        eprintln!("rillway: could not play a sound: {error}");
    }
    result.is_ok()
}

fn play_all(sounds: &[Sound], volume: f32) {
    for sound in sounds {
        if let Err(error) = run_player(*sound, volume) {
            eprintln!("rillway: could not play a sound with pw-play: {error}");
            return;
        }
    }
}

fn run_player(sound: Sound, volume: f32) -> io::Result<()> {
    let status = Command::new("pw-play")
        .args(["--media-role", "Notification", "--latency", "20ms"])
        .arg("--volume")
        .arg(volume.min(1.0).to_string())
        .arg("-")
        .stdin(open(sound.file())?)
        .stdout(Stdio::null())
        .status()?;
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
        for sound in [Sound::Lock, Sound::Unlock] {
            let mut contents = Vec::new();
            open(sound.file())?.read_to_end(&mut contents)?;
            assert!(contents.starts_with(b"fLaC"));
            assert_eq!(contents, sound.file());
        }
        Ok(())
    }
}
