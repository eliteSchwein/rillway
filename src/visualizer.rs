//! Reads the levels of the sound that is playing from `cava`.

use std::{
    io::{self, BufRead, BufReader, Write},
    process::{Child, ChildStdout, Command, Stdio},
    sync::mpsc::{self, Sender},
    thread,
};

pub(crate) const BARS: usize = 10;
/// The height of the highest bar in pixels, which makes finer steps useless.
const MAX_LEVEL: i32 = 18;
/// Higher rates cost more than they show at this size.
const FRAME_RATE: u32 = 30;

#[derive(Debug, PartialEq)]
pub(crate) enum Update {
    /// Between 0 and `MAX_LEVEL`.
    Levels([i32; BARS]),
    /// `cava` is not installed or does not work.
    Unavailable,
}

/// The returned channel starts and stops the visualizer. It ends once that is dropped or
/// `publish` returns false.
pub(crate) fn start(
    publish: impl Fn(Update) -> bool + Clone + Send + 'static,
) -> io::Result<Sender<bool>> {
    let (sender, requests) = mpsc::channel();
    thread::Builder::new()
        .name("visualizer".into())
        .spawn(move || {
            let mut cava: Option<Child> = None;
            for is_wanted in requests {
                if is_wanted && cava.is_none() {
                    match spawn(publish.clone()) {
                        Ok(child) => cava = Some(child),
                        Err(error) => {
                            eprintln!("rillway: the visualizer needs cava: {error}");
                            publish(Update::Unavailable);
                            return;
                        }
                    }
                } else if !is_wanted && let Some(child) = cava.take() {
                    stop(child);
                }
            }
            if let Some(child) = cava {
                stop(child);
            }
        })?;
    Ok(sender)
}

fn spawn(publish: impl Fn(Update) -> bool + Send + 'static) -> io::Result<Child> {
    let mut child = Command::new("cava")
        .args(["-p", "/dev/stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("no input"))
        // Closes the input afterwards, which tells cava that the configuration is complete.
        .and_then(|mut input| input.write_all(configuration().as_bytes()))
        .and_then(|()| {
            child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("no output"))
        })
        .and_then(|output| {
            thread::Builder::new()
                .name("visualizer-levels".into())
                .spawn(move || read(output, publish))
        });
    if let Err(error) = result {
        stop(child);
        return Err(error);
    }
    Ok(child)
}

fn stop(mut child: Child) {
    // It fails if cava has already quit, which is just as good.
    let _ = child.kill();
    if let Err(error) = child.wait() {
        eprintln!("rillway: could not stop cava: {error}");
    }
}

fn configuration() -> String {
    format!(
        "[general]\nbars = {BARS}\nframerate = {FRAME_RATE}\n\
         [output]\nmethod = raw\nraw_target = /dev/stdout\ndata_format = ascii\n\
         ascii_max_range = {MAX_LEVEL}\nchannels = mono\n"
    )
}

fn read(output: ChildStdout, publish: impl Fn(Update) -> bool) {
    let mut shown = None;
    for line in BufReader::new(output).lines().map_while(Result::ok) {
        let levels = parse(&line);
        // Drawing the same picture again, for example during silence, would be wasted.
        if let Some(levels) = levels
            && shown != Some(levels)
        {
            shown = Some(levels);
            if !publish(Update::Levels(levels)) {
                return;
            }
        }
    }
    publish(Update::Levels([0; BARS]));
}

fn parse(line: &str) -> Option<[i32; BARS]> {
    let mut levels = [0; BARS];
    let mut values = line.trim_end_matches(';').split(';');
    for level in &mut levels {
        *level = values.next()?.parse::<i32>().ok()?.clamp(0, MAX_LEVEL);
    }
    values.next().is_none().then_some(levels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_frames_are_used() {
        assert_eq!(
            parse("0;1;2;3;4;5;6;7;18;99;"),
            Some([0, 1, 2, 3, 4, 5, 6, 7, 18, 18])
        );
        assert_eq!(parse("1;2;3;"), None);
        assert_eq!(parse("0;1;2;3;4;5;6;7;8;9;10;"), None);
        assert_eq!(parse("0;1;2;3;4;5;6;7;8;x;"), None);
        assert_eq!(parse(""), None);
    }
}
