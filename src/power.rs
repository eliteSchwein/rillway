//! Reads and changes the power profile of power-profiles-daemon.

use zbus::{Connection, ObjectPath, OwnedVariant};

use crate::{
    PowerProfile,
    bus::{Properties, call, get, set},
};

const SERVICE: &str = "org.freedesktop.UPower.PowerProfiles";
const PATH: ObjectPath<'static> =
    ObjectPath::from_static_str_unchecked("/org/freedesktop/UPower/PowerProfiles");

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Power {
    pub(crate) active: PowerProfile,
    /// Not every computer has all of them.
    pub(crate) available: Vec<PowerProfile>,
    /// Why the computer is slower than the performance profile allows, for example
    /// `high-operating-temperature`.
    pub(crate) degraded: Option<String>,
}

fn name(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::PowerSaver => "power-saver",
        PowerProfile::Balanced => "balanced",
        PowerProfile::Performance => "performance",
    }
}

fn profile(text: &str) -> Option<PowerProfile> {
    [
        PowerProfile::PowerSaver,
        PowerProfile::Balanced,
        PowerProfile::Performance,
    ]
    .into_iter()
    .find(|profile| name(*profile) == text)
}

/// Returns `None` if the service is not installed.
pub(crate) fn read(connection: &Connection) -> Option<Power> {
    let properties = call(
        connection,
        SERVICE,
        &PATH,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        &(SERVICE,),
    );
    parse(&properties.ok()?)
}

fn parse(properties: &Properties) -> Option<Power> {
    let available = get::<Vec<OwnedVariant>>(properties, "Profiles")?
        .into_iter()
        .filter_map(|entry| {
            profile(&get::<String>(
                &Properties::try_from(entry).ok()?,
                "Profile",
            )?)
        })
        .collect();
    Some(Power {
        active: profile(&get::<String>(properties, "ActiveProfile")?)?,
        available,
        degraded: get(properties, "PerformanceDegraded")
            .filter(|reason: &String| !reason.is_empty()),
    })
}

pub(crate) fn select(connection: &Connection, profile: PowerProfile) -> zbus::Result<()> {
    set(
        connection,
        SERVICE,
        &PATH,
        SERVICE,
        "ActiveProfile",
        name(profile),
    )
}

#[cfg(test)]
mod tests {
    use zbus::Variant;

    use super::*;

    fn properties(active: &str, degraded: &str) -> Properties {
        let entry = |name: &str| {
            std::collections::HashMap::from([(
                "Profile".to_owned(),
                Variant::from(name.to_owned()),
            )])
        };
        let profiles = vec![entry("power-saver"), entry("cooler"), entry("performance")];
        [
            ("Profiles", Variant::from(profiles)),
            ("ActiveProfile", Variant::from(active.to_owned())),
            ("PerformanceDegraded", Variant::from(degraded.to_owned())),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), OwnedVariant::try_from(value).unwrap()))
        .collect()
    }

    #[test]
    fn profiles_are_read() {
        let power = parse(&properties("performance", "")).unwrap();
        assert_eq!(power.active, PowerProfile::Performance);
        // Unknown ones cannot be shown.
        assert_eq!(
            power.available,
            [PowerProfile::PowerSaver, PowerProfile::Performance]
        );
        assert_eq!(power.degraded, None);
        let power = parse(&properties("power-saver", "lap-detected")).unwrap();
        assert_eq!(power.degraded.as_deref(), Some("lap-detected"));
        assert_eq!(parse(&properties("cooler", "")), None);
        assert_eq!(parse(&Properties::new()), None);
    }
}
