//! Shows the monitors in the settings.

use std::time::Instant;

use slint::{ModelRc, SharedString};

use crate::{
    MonitorChoice, MonitorTile, SelectOption, SettingsWindow,
    displays::{Display, DisplayEditor, DisplayEvent},
    models,
};

/// The lists of the selected monitor, in the order in which they are shown.
const CHOICES: [fn(usize) -> DisplayEvent; 6] = [
    DisplayEvent::Resolution,
    DisplayEvent::Rate,
    DisplayEvent::Scale,
    DisplayEvent::Transform,
    DisplayEvent::Mirror,
    DisplayEvent::Sync,
];

/// In the order of their numbers in Hyprland.
const TRANSFORMS: [(&str, &str); 8] = [
    ("NORMAL", "Landscape"),
    ("90°", "Portrait"),
    ("180°", "Upside down"),
    ("270°", "Portrait, the other way"),
    ("FLIPPED", "Like in a mirror"),
    ("FLIP 90°", "Flipped portrait"),
    ("FLIP 180°", "Flipped upside down"),
    ("FLIP 270°", "Flipped, the other way"),
];

/// The first one leaves it to the configuration. The others are in the order of `AdaptiveSync`.
const SYNC: [(&str, &str); 5] = [
    ("DEFAULT", "Leaves it to your config"),
    ("OFF", "Always the same rate"),
    ("ON", "Follows the frame rate"),
    ("FULLSCREEN", "Only in full screen"),
    ("GAMES", "Full-screen games, videos"),
];

pub(crate) fn connect(window: &SettingsWindow, emit: impl Fn(DisplayEvent) + Clone + 'static) {
    let on = |event: DisplayEvent| {
        let emit = emit.clone();
        move || emit(event)
    };
    window.on_toggle_monitor(on(DisplayEvent::Toggle));
    window.on_apply_monitors(on(DisplayEvent::Apply));
    window.on_discard_monitors(on(DisplayEvent::Discard));
    window.on_keep_monitors(on(DisplayEvent::Keep));
    window.on_revert_monitors(on(DisplayEvent::Revert));
    window.on_link_monitors(on(DisplayEvent::Link));
    window.on_select_monitor({
        let emit = emit.clone();
        move |index| {
            if let Ok(index) = usize::try_from(index) {
                emit(DisplayEvent::Select(index));
            }
        }
    });
    window.on_move_monitor({
        let emit = emit.clone();
        move |index, x, y| {
            if let Ok(index) = usize::try_from(index) {
                emit(DisplayEvent::Move(index, x, y));
            }
        }
    });
    window.on_choose_for_monitor(move |choice, option| {
        if let (Ok(choice), Ok(option)) = (usize::try_from(choice), usize::try_from(option))
            && let Some(event) = CHOICES.get(choice)
        {
            emit(event(option));
        }
    });
}

pub(crate) fn show(window: &SettingsWindow, editor: &DisplayEditor, now: Instant) {
    let displays = editor.displays();
    let selected = editor.selected();
    let placed = || displays.iter().filter(|display| display.is_placed());
    let total = placed().fold((0, 0), |(width, height), display| {
        let size = display.size();
        (
            width.max(display.x + size.0),
            height.max(display.y + size.1),
        )
    });
    let tiles = displays
        .iter()
        .enumerate()
        .filter(|(_, display)| display.is_placed())
        .map(|(index, display)| {
            let (width, height) = display.size();
            MonitorTile {
                index: index as i32,
                name: display.name.as_str().into(),
                details: size_text(display.mode.resolution()),
                left: display.x as f32,
                top: display.y as f32,
                wide: width as f32,
                high: height as f32,
                active: selected.is_some_and(|(selected, _)| selected == index),
            }
        })
        .collect();
    window.set_monitor_tiles(models::update(window.get_monitor_tiles(), tiles));
    window.set_monitors_width(total.0 as f32);
    window.set_monitors_height(total.1 as f32);

    let names = displays
        .iter()
        .map(|display| SharedString::from(display.name.as_str()))
        .collect();
    window.set_monitor_names(models::update(window.get_monitor_names(), names));
    window.set_monitor(selected.map_or(0, |(index, _)| index as i32));
    if let Some((_, display)) = selected {
        let name = if display.description.is_empty() {
            &display.name
        } else {
            &display.description
        };
        window.set_monitor_name(name.as_str().into());
        window.set_monitor_on(display.is_on);
        let can_toggle = !display.is_placed() || editor.can_give_way();
        window.set_can_toggle_monitor(can_toggle);
        window.set_monitor_details(state_text(display, can_toggle).into());
    }
    let choices = selected
        .filter(|(_, display)| display.is_on)
        .map_or_else(Vec::new, |(_, display)| choices(display, editor));
    window.set_monitor_choices(models::update(window.get_monitor_choices(), choices));

    window.set_monitors_loaded(editor.is_loaded());
    window.set_monitors_changed(editor.has_changes());
    window.set_monitors_waiting(editor.is_waiting());
    window.set_monitors_problem(editor.problem().into());
    // 0 while there is nothing to confirm.
    window.set_monitors_seconds(editor.seconds_left(now).unwrap_or_default() as i32);
}

fn state_text(display: &Display, can_toggle: bool) -> String {
    if !display.is_on {
        "Off".into()
    } else if let Some(source) = &display.mirrors {
        format!("Mirrors {source}")
    } else if can_toggle {
        format!("On, at {} × {}", display.x, display.y)
    } else {
        "The only one that is on".into()
    }
}

fn choices(display: &Display, editor: &DisplayEditor) -> Vec<MonitorChoice> {
    let resolution = display.mode.resolution();
    let resolutions = display.resolutions();
    let rates = display.rates(resolution);
    let scales = display.scales();
    let sources = editor.sources();
    let choice = |title: &str, details: &str, options: Vec<SelectOption>, current| MonitorChoice {
        title: title.into(),
        details: details.into(),
        options: ModelRc::from(options.as_slice()),
        current: Option::<usize>::unwrap_or_default(current) as i32,
    };
    let named = |(name, details): &(&str, &str)| option(*name, *details);
    vec![
        choice(
            "Resolution",
            "",
            resolutions
                .iter()
                .map(|size| {
                    let best = display.rates(*size).first().copied().unwrap_or_default();
                    option(size_text(*size), format!("Up to {}", rate_text(best)))
                })
                .collect(),
            resolutions.iter().position(|size| *size == resolution),
        ),
        choice(
            "Refresh rate",
            "",
            rates
                .iter()
                .map(|rate| option(rate_text(*rate), ""))
                .collect(),
            rates.iter().position(|rate| *rate == display.mode.rate),
        ),
        choice(
            "Scale",
            &format!("Room for {}", size_text(display.size_at(display.scale()))),
            scales
                .iter()
                .map(|scale| option(scale_text(*scale), size_text(display.size_at(*scale))))
                .collect(),
            scales.iter().position(|scale| *scale == display.scale()),
        ),
        choice(
            "Rotation",
            "",
            TRANSFORMS.iter().map(named).collect(),
            usize::try_from(display.transform).ok(),
        ),
        choice(
            "Mirror",
            "Shows the same as another screen",
            std::iter::once(option("NOTHING", "Has its own desktops"))
                .chain(
                    sources
                        .iter()
                        .map(|source| option(source.name.as_str(), source.description.as_str())),
                )
                .collect(),
            sources
                .iter()
                .position(|source| Some(&source.name) == display.mirrors.as_ref())
                .map(|position| position + 1),
        ),
        choice(
            "Adaptive sync",
            "Also known as VRR, FreeSync or G-Sync",
            SYNC.iter().map(named).collect(),
            display.sync.map(|sync| sync as usize + 1),
        ),
    ]
}

fn option(name: impl Into<SharedString>, details: impl Into<SharedString>) -> SelectOption {
    SelectOption {
        name: name.into(),
        details: details.into(),
    }
}

fn size_text((width, height): (i32, i32)) -> SharedString {
    format!("{width} × {height}").into()
}

fn rate_text(rate: i32) -> String {
    match rate % 100 {
        0 => format!("{} Hz", rate / 100),
        rest => format!("{}.{rest:02} Hz", rate / 100),
    }
}

fn scale_text(steps: i32) -> String {
    format!("{} %", (f64::from(steps) / 1.2).round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_readable() {
        assert_eq!(rate_text(14400), "144 Hz");
        assert_eq!(rate_text(5994), "59.94 Hz");
        assert_eq!(rate_text(6004), "60.04 Hz");
        assert_eq!(scale_text(160), "133 %");
        assert_eq!(size_text((1024, 600)), "1024 × 600");
    }
}
