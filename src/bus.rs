//! Short forms for talking to services on the system bus.
//!
//! Everything here waits for the answer, because each service is followed by a thread of its own.
//! `block_on` must not be used by the methods of an interface that Rillway provides: it panics
//! there.

use std::{collections::HashMap, time::Duration};

use futures_lite::{Stream, StreamExt};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, DynamicType, Message, MessageStream, ObjectPath, OwnedObjectPath, OwnedVariant,
    Type, Variant, block_on, connection::Builder, fdo::DBusProxy, message::Type as MessageType,
};

pub(crate) type Properties = HashMap<String, OwnedVariant>;
/// The properties of all objects by path and interface.
pub(crate) type Objects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

pub(crate) fn connect(timeout: Duration) -> zbus::Result<Connection> {
    block_on(Builder::system().method_timeout(timeout).build())
}

pub(crate) fn call<T: DeserializeOwned + Type>(
    connection: &Connection,
    service: &str,
    path: &ObjectPath<'_>,
    interface: &str,
    method: &str,
    arguments: &(impl Serialize + DynamicType),
) -> zbus::Result<T> {
    block_on(connection.call_method(Some(service), path, Some(interface), method, arguments))?
        .body()
        .deserialize()
}

pub(crate) fn objects(
    connection: &Connection,
    service: &str,
    root: &'static str,
) -> zbus::Result<Objects> {
    call(
        connection,
        service,
        &ObjectPath::from_static_str(root)?,
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        &(),
    )
}

pub(crate) fn set<'a>(
    connection: &Connection,
    service: &str,
    path: &ObjectPath<'_>,
    interface: &str,
    property: &str,
    value: impl Into<Variant<'a>>,
) -> zbus::Result<()> {
    call(
        connection,
        service,
        path,
        "org.freedesktop.DBus.Properties",
        "Set",
        &(interface, property, value.into()),
    )
}

/// Returns `None` if the property is missing or has another type.
pub(crate) fn get<T: TryFrom<OwnedVariant>>(properties: &Properties, name: &str) -> Option<T> {
    T::try_from(properties.get(name)?.try_clone().ok()?).ok()
}

/// The signals of a service that match one of the rules, from now on. Ends when the connection
/// does.
pub(crate) fn signals(
    connection: &Connection,
    service: &'static str,
    rules: &[String],
) -> zbus::Result<impl Iterator<Item = Message> + use<>> {
    let messages = Incoming(MessageStream::from(connection));
    add_match_rules(connection, rules)?;
    let connection = connection.clone();
    Ok(messages.flatten().filter(move |message| {
        message.message_type() == MessageType::Signal && is_from(&connection, message, service)
    }))
}

/// Waits for each item of a stream. Ends when the connection does.
pub(crate) struct Incoming<S>(pub(crate) S);

impl<S: Stream + Unpin> Iterator for Incoming<S> {
    type Item = S::Item;

    fn next(&mut self) -> Option<Self::Item> {
        block_on(self.0.next())
    }
}

/// Lets the bus also send the messages that match one of the rules.
pub(crate) fn add_match_rules(connection: &Connection, rules: &[String]) -> zbus::Result<()> {
    let bus = block_on(DBusProxy::new(connection))?;
    for rule in rules {
        block_on(bus.add_match_rule(rule.as_str().try_into()?))?;
    }
    Ok(())
}

/// Every program can send a signal directly to another one, whatever its rules are. The bus
/// adds the true sender.
fn is_from(connection: &Connection, message: &Message, service: &str) -> bool {
    let header = message.header();
    let Some(sender) = header.sender() else {
        return false;
    };
    let owner: zbus::Result<String> = call(
        connection,
        "org.freedesktop.DBus",
        &ObjectPath::from_static_str_unchecked("/org/freedesktop/DBus"),
        "org.freedesktop.DBus",
        "GetNameOwner",
        &(service,),
    );
    owner.is_ok_and(|owner| owner == sender.as_str())
}
