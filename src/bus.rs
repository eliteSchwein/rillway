//! Short forms for talking to services on the system bus.

use std::{collections::HashMap, time::Duration};

use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    blocking::{Connection, connection::Builder},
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
