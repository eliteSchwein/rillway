//! Short forms for talking to services on the system bus.

use std::{collections::HashMap, time::Duration};

use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Message,
    blocking::{Connection, MessageIterator, connection::Builder, fdo::DBusProxy},
    message::Type as MessageType,
    zvariant::{DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Type, Value},
};

pub(crate) type Properties = HashMap<String, OwnedValue>;
/// The properties of all objects by path and interface.
pub(crate) type Objects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

pub(crate) fn connect(timeout: Duration) -> zbus::Result<Connection> {
    Builder::system()?.method_timeout(timeout).build()
}

pub(crate) fn call<T: DeserializeOwned + Type>(
    connection: &Connection,
    service: &str,
    path: &ObjectPath<'_>,
    interface: &str,
    method: &str,
    arguments: &(impl Serialize + DynamicType),
) -> zbus::Result<T> {
    connection
        .call_method(Some(service), path, Some(interface), method, arguments)?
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
    value: impl Into<Value<'a>>,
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
pub(crate) fn get<T: TryFrom<OwnedValue>>(properties: &Properties, name: &str) -> Option<T> {
    T::try_from(properties.get(name)?.try_clone().ok()?).ok()
}

/// The signals of a service that match one of the rules, from now on. Ends when the connection
/// does.
pub(crate) fn signals(
    connection: &Connection,
    service: &'static str,
    rules: &[String],
) -> zbus::Result<impl Iterator<Item = Message> + use<>> {
    let messages = MessageIterator::from(connection);
    let bus = DBusProxy::new(connection)?;
    for rule in rules {
        bus.add_match_rule(rule.as_str().try_into()?)?;
    }
    let connection = connection.clone();
    Ok(messages.flatten().filter(move |message| {
        message.message_type() == MessageType::Signal && is_from(&connection, message, service)
    }))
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
