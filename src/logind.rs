//! The login session that `loginctl` controls.

use std::time::Duration;

use zbus::{Connection, Message, ObjectPath, OwnedFd, OwnedObjectPath, OwnedVariant};

use crate::bus;

const SERVICE: &str = "org.freedesktop.login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const MANAGER_PATH: ObjectPath<'static> =
    ObjectPath::from_static_str_unchecked("/org/freedesktop/login1");
const SESSION: &str = "org.freedesktop.login1.Session";
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(crate) struct Session {
    connection: Connection,
    path: OwnedObjectPath,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Signal {
    Lock,
    Unlock,
    /// The computer is about to sleep.
    Sleep,
    Wake,
}

impl Session {
    pub(crate) fn find() -> zbus::Result<Self> {
        let connection = bus::connect(TIMEOUT)?;
        // Services do not belong to a session. "auto" is the graphical one of the user then.
        let path = bus::call(
            &connection,
            SERVICE,
            &MANAGER_PATH,
            MANAGER,
            "GetSession",
            &("auto",),
        )?;
        Ok(Self { connection, path })
    }

    /// Tells everybody whether the session is locked.
    pub(crate) fn set_locked(&self, is_locked: bool) -> zbus::Result<()> {
        bus::call(
            &self.connection,
            SERVICE,
            &self.path,
            SESSION,
            "SetLockedHint",
            &(is_locked,),
        )
    }

    pub(crate) fn is_locked(&self) -> zbus::Result<bool> {
        let value: OwnedVariant = bus::call(
            &self.connection,
            SERVICE,
            &self.path,
            "org.freedesktop.DBus.Properties",
            "Get",
            &(SESSION, "LockedHint"),
        )?;
        value.try_into()
    }

    /// Whether the computer is about to sleep.
    pub(crate) fn is_going_to_sleep(&self) -> zbus::Result<bool> {
        let value: OwnedVariant = bus::call(
            &self.connection,
            SERVICE,
            &MANAGER_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            &(MANAGER, "PreparingForSleep"),
        )?;
        value.try_into()
    }

    /// The computer only goes to sleep after the result was dropped, or after some seconds.
    pub(crate) fn delay_sleep(&self) -> zbus::Result<OwnedFd> {
        bus::call(
            &self.connection,
            SERVICE,
            &MANAGER_PATH,
            MANAGER,
            "Inhibit",
            &("sleep", "Rillway", "Lock the screen", "delay"),
        )
    }

    /// Everything that happens from now on. Ends when the connection does.
    pub(crate) fn signals(&self) -> zbus::Result<impl Iterator<Item = Signal> + use<>> {
        let rules = [
            format!(
                "type='signal',sender='{SERVICE}',interface='{SESSION}',path='{}'",
                self.path.as_str()
            ),
            format!(
                "type='signal',sender='{SERVICE}',interface='{MANAGER}',member='PrepareForSleep'"
            ),
        ];
        let path = self.path.clone();
        Ok(bus::signals(&self.connection, SERVICE, &rules)?
            .filter_map(move |message| Signal::read(&message, &path)))
    }
}

impl Signal {
    /// Those about other sessions do not count.
    fn read(message: &Message, session: &ObjectPath) -> Option<Self> {
        let header = message.header();
        if header.interface()?.as_str() == SESSION && header.path()? != session {
            return None;
        }
        match (header.interface()?.as_str(), header.member()?.as_str()) {
            (SESSION, "Lock") => Some(Self::Lock),
            (SESSION, "Unlock") => Some(Self::Unlock),
            (MANAGER, "PrepareForSleep") => match message.body().deserialize::<bool>() {
                Ok(true) => Some(Self::Sleep),
                Ok(false) => Some(Self::Wake),
                Err(_) => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_are_told_apart() {
        let session = ObjectPath::from_static_str_unchecked("/org/freedesktop/login1/session/_31");
        let read_at = |path: &str, interface, member, sleeps: Option<bool>| {
            let message = Message::signal(path, interface, member);
            let message = match sleeps {
                Some(sleeps) => message.build(&sleeps),
                None => message.build(&()),
            };
            Signal::read(&message.unwrap(), &session)
        };
        let read = |interface, member, sleeps| read_at(&session, interface, member, sleeps);
        let other = "/org/freedesktop/login1/session/_32";
        assert_eq!(read_at(other, SESSION, "Unlock", None), None);
        assert_eq!(read(SESSION, "Lock", None), Some(Signal::Lock));
        assert_eq!(read(SESSION, "Unlock", None), Some(Signal::Unlock));
        let sleep = |sleeps| read(MANAGER, "PrepareForSleep", sleeps);
        assert_eq!(sleep(Some(true)), Some(Signal::Sleep));
        assert_eq!(sleep(Some(false)), Some(Signal::Wake));
        assert_eq!(sleep(None), None);
        // Other interfaces must not be able to unlock anything.
        assert_eq!(read("org.example.Session", "Unlock", None), None);
        assert_eq!(read(SESSION, "PauseDevice", None), None);
    }
}
