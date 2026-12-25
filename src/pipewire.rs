//! Reads what PipeWire is doing from `pw-dump`.

use std::{
    collections::HashMap,
    io,
    process::{Command, Stdio},
};

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(crate) struct Object {
    id: u32,
    #[serde(rename = "type")]
    interface: String,
    #[serde(default)]
    info: Option<Info>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Info {
    pub(crate) state: Option<String>,
    props: Option<HashMap<String, Value>>,
    pub(crate) output_node_id: Option<u32>,
    pub(crate) output_port_id: Option<u32>,
    pub(crate) input_node_id: Option<u32>,
    pub(crate) input_port_id: Option<u32>,
}

impl Info {
    pub(crate) fn text(&self, name: &str) -> Option<&str> {
        self.props.as_ref()?.get(name)?.as_str()
    }

    pub(crate) fn number(&self, name: &str) -> Option<u32> {
        // Some clients send numbers as text.
        match self.props.as_ref()?.get(name)? {
            Value::String(text) => text.parse().ok(),
            value => value.as_u64()?.try_into().ok(),
        }
    }
}

pub(crate) fn read() -> io::Result<Vec<Object>> {
    let output = Command::new("pw-dump")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!("pw-dump: {}", output.status)));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// Returns all objects of a type, such as `Node`, with their numbers.
pub(crate) fn of_type<'a>(
    objects: &'a [Object],
    name: &'a str,
) -> impl Iterator<Item = (u32, &'a Info)> {
    objects
        .iter()
        .filter(move |object| object.interface.rsplit(':').next() == Some(name))
        .filter_map(|object| Some((object.id, object.info.as_ref()?)))
}
