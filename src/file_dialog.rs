//! Lets the user choose files with the dialog of the system, which the desktop portal opens.

use std::{
    collections::HashMap,
    ffi::OsString,
    io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    thread,
};

use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Proxy, Variant, block_on};

use crate::bus::{self, Incoming};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Folder,
    Image,
    /// For the lock screen.
    LockPicture,
    ShareFile,
}

pub(crate) struct Request {
    pub(crate) kind: Kind,
    /// Where the dialog begins.
    pub(crate) folder: PathBuf,
    /// The exported handle of the window that the dialog belongs to.
    pub(crate) parent: Option<String>,
}

/// Opens the dialog and publishes what was chosen, or `None` if it was canceled.
pub(crate) fn open(
    request: Request,
    publish: impl FnOnce(Kind, Result<Option<PathBuf>, String>) + Send + 'static,
) -> io::Result<()> {
    // It stays open for as long as the user wants, so it has its own thread.
    thread::Builder::new()
        .name("file-dialog".into())
        .spawn(move || {
            let result = choose(&request).map_err(|error| error.to_string());
            publish(request.kind, result);
        })?;
    Ok(())
}

fn choose(request: &Request) -> zbus::Result<Option<PathBuf>> {
    let connection = block_on(Connection::session())?;
    let name = connection
        .unique_name()
        .ok_or_else(|| zbus::Error::Failure("the session bus gave no name".into()))?;
    // One connection opens only one dialog, so the token does not have to be unique.
    let token = "rillway";
    let handle = answer_path(name, token);
    // The answer could arrive before the call returns.
    let answer = block_on(Proxy::new(
        &connection,
        PORTAL,
        handle.as_str(),
        "org.freedesktop.portal.Request",
    ))?;
    let mut answers = Incoming(block_on(answer.receive_signal("Response"))?);

    let (title, is_folder) = match request.kind {
        Kind::Folder => ("Choose the folder with your wallpapers", true),
        Kind::Image => ("Choose a wallpaper", false),
        Kind::LockPicture => ("Choose a picture for the lock screen", false),
        Kind::ShareFile => ("Choose a file to send with KDE Connect", false),
    };
    // The portal expects a zero at the end, because names do not have to be valid text.
    let mut folder = request.folder.as_os_str().as_bytes().to_vec();
    folder.push(0);
    let mut options = HashMap::from([
        ("handle_token", Variant::from(token)),
        ("modal", Variant::from(true)),
        ("directory", Variant::from(is_folder)),
        ("current_folder", Variant::from(folder)),
    ]);
    if matches!(request.kind, Kind::Image | Kind::LockPicture) {
        let types: Vec<(u32, &str)> = ["image/png", "image/jpeg", "image/webp"]
            .map(|kind| (1, kind))
            .into();
        options.insert("filters", Variant::from(vec![("Images", types)]));
    }
    let parent = request
        .parent
        .as_ref()
        .map_or_else(String::new, |parent| format!("wayland:{parent}"));
    let _: OwnedObjectPath = bus::call(
        &connection,
        PORTAL,
        &ObjectPath::from_static_str(PATH)?,
        "org.freedesktop.portal.FileChooser",
        "OpenFile",
        &(parent, title, options),
    )?;
    let Some(message) = answers.next() else {
        return Err(zbus::Error::Failure("the portal has stopped".into()));
    };
    let (code, mut results): (u32, HashMap<String, OwnedVariant>) = message.body().deserialize()?;
    // Canceling has its own code, but closing the window counts as a failure for some dialogs.
    if code != 0 {
        return Ok(None);
    }
    let uris = results.remove("uris").map(Vec::<String>::try_from);
    let uris = uris.transpose()?.unwrap_or_default();
    let path = uris.first().and_then(|uri| read_uri(uri));
    path.map(Some)
        .ok_or_else(|| zbus::Error::Failure("only local files can be used".into()))
}

/// Where the portal sends the answer to.
fn answer_path(name: &str, token: &str) -> String {
    let name = name.trim_start_matches(':').replace('.', "_");
    format!("{PATH}/request/{name}/{token}")
}

pub(crate) fn read_uri(uri: &str) -> Option<PathBuf> {
    let encoded = uri.strip_prefix("file://")?;
    let mut path = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        path.push(if byte == b'%' {
            let digit = |byte: u8| char::from(byte).to_digit(16);
            let (high, low) = (digit(bytes.next()?)?, digit(bytes.next()?)?);
            u8::try_from(high * 16 + low).ok()?
        } else {
            byte
        });
    }
    // Anything else would be on another computer.
    path.starts_with(b"/")
        .then(|| PathBuf::from(OsString::from_vec(path)))
}

pub(crate) fn file_uri(path: &Path) -> String {
    use std::fmt::Write;

    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_expected_where_the_portal_sends_them() {
        assert_eq!(
            answer_path(":1.42", "rillway"),
            "/org/freedesktop/portal/desktop/request/1_42/rillway"
        );
    }

    #[test]
    fn uris_become_paths() {
        let read = |uri| read_uri(uri).map(|path| path.to_string_lossy().into_owned());
        assert_eq!(read("file:///a/b.png"), Some("/a/b.png".into()));
        assert_eq!(
            read("file:///My%20Pictures/%C3%A4.png"),
            Some("/My Pictures/ä.png".into())
        );
        for wrong in [
            "file:///a%2",
            "file:///a%zz",
            "file://host/a",
            "https://a/b",
        ] {
            assert_eq!(read(wrong), None);
        }
    }

    #[test]
    fn paths_are_encoded_as_local_file_uris() {
        let path = Path::new("/My Files/ä #?.txt");
        let uri = file_uri(path);
        assert_eq!(uri, "file:///My%20Files/%C3%A4%20%23%3F.txt");
        assert_eq!(read_uri(&uri).as_deref(), Some(path));
    }
}
