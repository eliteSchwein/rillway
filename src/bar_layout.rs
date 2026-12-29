//! Decides where everything in the bar goes. The three groups consist of sections with dividers
//! in between. If there is not enough room, the less important sections shrink and disappear.

use std::{cell::RefCell, rc::Rc};

use crate::{
    BarContents, BarGeometry, BarGroup, BarSection, TopBar,
    config::{self, Element},
};

/// Between the contents of two sections, with the divider in the middle.
const GAP: f32 = 38.0;
/// From the end of the contents to the divider and to the middle of it.
const DIVIDER: f32 = 6.0;
const BOUNDARY: f32 = 19.0;
/// How far slanted edges reach to both sides of their middle.
const LEAN: f32 = 10.0;
/// What stays free next to the group in the middle.
const DISTANCE: f32 = 12.0;
/// Of a desktop, a tray icon and a meter with the space after it.
const CELL: f32 = 26.0;
const METER: f32 = 88.0;
/// What meters leave for tray icons in the same group.
const TRAY_RESERVE: f32 = 116.0;
/// The visualizer and the buttons.
const MEDIA_CONTROLS: f32 = 127.0;
const TIME_WIDTH: f32 = 86.0;
const DATE_GAP: f32 = 34.0;

/// Who gets room first.
const PRIORITIES: [Element; Element::ALL.len()] = [
    Element::Clock,
    Element::Apps,
    Element::ControlCenter,
    Element::Activity,
    Element::Notifications,
    Element::Desktops,
    Element::System,
    Element::Tray,
    Element::KdeConnect,
    Element::Media,
    Element::Window,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Side {
    Left,
    Center,
    Right,
}

/// The edges of a section, as `top-bar.slint` numbers them.
const SLANTED: i32 = 0;
const STRAIGHT: i32 = 1;
const CUT: i32 = 2;

/// What is visible on one monitor, from left to right.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layout([Vec<Element>; 3]);

impl Default for Layout {
    fn default() -> Self {
        Self::new(&config::Bar::default(), "")
    }
}

impl Layout {
    pub(crate) fn new(settings: &config::Bar, monitor: &str) -> Self {
        if !settings.is_enabled(monitor) {
            return Self([Vec::new(), Vec::new(), Vec::new()]);
        }
        let settings = settings.completed();
        let visible = |elements: &[Element]| {
            elements
                .iter()
                .copied()
                .filter(|element| !settings.is_hidden(*element, monitor))
                .collect()
        };
        Self([&settings.left, &settings.center, &settings.right].map(|group| visible(group)))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.iter().all(Vec::is_empty)
    }

    pub(crate) fn side(&self, element: Element) -> Option<Side> {
        [Side::Left, Side::Center, Side::Right]
            .into_iter()
            .zip(&self.0)
            .find_map(|(side, group)| group.contains(&element).then_some(side))
    }

    fn arrange(&self, contents: &BarContents) -> BarGeometry {
        let width = contents.width;
        let mut geometry = BarGeometry::default();
        let [left, center, right] = &self.0;

        // The outer groups keep what they need, and the middle one stays in the middle.
        let needed = total(&fit(left, Side::Left, 0.0, contents), Side::Left, contents);
        let share = if width < 700.0 { width } else { width * 0.6 };
        let center_room = share.min(width - 2.0 * (needed + DISTANCE));
        let center = fit(center, Side::Center, center_room, contents);
        let size = total(&center, Side::Center, contents);
        // Very narrow bars have no room for anything on the right.
        let start = if width < 430.0 {
            width - size
        } else {
            (width - size) / 2.0
        };
        let (left_room, mut right_room) = if center.is_empty() {
            (width / 2.0, 0.0)
        } else {
            let room = width - start - size - DISTANCE;
            (start - DISTANCE, room)
        };
        geometry.center = place(&center, Side::Center, start, contents, &mut geometry);

        let left = fit(left, Side::Left, left_room, contents);
        geometry.left = place(&left, Side::Left, 0.0, contents, &mut geometry);
        if center.is_empty() {
            right_room = width - geometry.left.right - DISTANCE;
        }
        let right = fit(right, Side::Right, right_room, contents);
        let start = width - total(&right, Side::Right, contents);
        geometry.right = place(&right, Side::Right, start, contents, &mut geometry);
        geometry
    }
}

struct Section {
    element: Element,
    width: f32,
    /// How many desktops, meters or icons are shown.
    count: i32,
    /// Less than 1 while it appears or disappears.
    reveal: f32,
}

/// Chooses what fits into the room, in the order of the group.
fn fit(group: &[Element], side: Side, room: f32, contents: &BarContents) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    // The widest that both ends can get.
    let mut free = room - 36.0;
    for element in PRIORITIES {
        if !group.contains(&element) {
            continue;
        }
        let gap = if sections.is_empty() { 0.0 } else { GAP };
        let reserve = if group.contains(&Element::Tray) && contents.tray > 0 {
            TRAY_RESERVE
        } else {
            0.0
        };
        // The time is always there, however narrow the bar is.
        let is_needed = matches!(element, Element::Clock | Element::Apps) && side != Side::Right;
        if let Some(section) = measure(element, free - gap, reserve, contents)
            && (is_needed || section.width <= free - gap)
        {
            free -= gap + section.width;
            sections.push(section);
        }
    }
    let position = |section: &Section| group.iter().position(|known| *known == section.element);
    sections.sort_by_key(position);
    for section in &mut sections {
        section.width *= section.reveal;
    }
    sections
}

/// Returns `None` if there is nothing to show, or no room for the least of it.
fn measure(element: Element, room: f32, reserve: f32, contents: &BarContents) -> Option<Section> {
    let is_wide = contents.width >= 700.0;
    let section = |width: f32| Section {
        element,
        width,
        count: 0,
        reveal: 1.0,
    };
    // As many of them as fit.
    let several = |count: i32, size: f32, extra: f32, reserve: f32| {
        let capacity = ((room - reserve - extra) / size).floor() as i32;
        let count = count.min(capacity);
        (is_wide && count > 0).then(|| Section {
            count,
            ..section(count as f32 * size + extra)
        })
    };
    match element {
        Element::Clock if has_date(contents) => {
            Some(section(TIME_WIDTH + 2.0 * (DATE_GAP + contents.date_width)))
        }
        Element::Clock => Some(section(TIME_WIDTH)),
        Element::Apps => Some(section(18.0)),
        Element::ControlCenter => is_wide.then(|| section(contents.status_width)),
        Element::KdeConnect => {
            (is_wide && contents.kde_connect_available).then(|| section(contents.kde_connect_width))
        }
        Element::Activity => (is_wide && contents.activity_reveal > 0.0).then(|| Section {
            reveal: contents.activity_reveal,
            ..section(contents.activity_width.max(0.0))
        }),
        // The desktops are more important than it on small monitors.
        Element::Notifications => {
            (contents.width >= 900.0).then(|| section(14.0 + contents.count_width))
        }
        Element::Desktops => several(contents.desktops, CELL, -10.0, 0.0),
        Element::System => several(contents.meters, METER, -18.0, reserve),
        Element::Tray => several(contents.tray, CELL, 0.0, 0.0),
        Element::Media => {
            let text = room - MEDIA_CONTROLS;
            (is_wide && contents.has_media && text >= 60.0)
                .then(|| section(MEDIA_CONTROLS + contents.media_width.min(220.0).min(text)))
        }
        Element::Window => {
            let text = room.min(410.0) - contents.icon_width;
            (is_wide && contents.window_reveal > 0.0 && text >= 50.0).then(|| Section {
                reveal: contents.window_reveal,
                ..section(contents.icon_width + contents.window_width.min(text))
            })
        }
    }
}

fn has_date(contents: &BarContents) -> bool {
    contents.width >= 900.0
}

/// The space between the start of the group and the contents of its first section.
fn lead(section: &Section, side: Side, contents: &BarContents) -> f32 {
    match (side, section.element) {
        (Side::Left, _) => 16.0,
        (Side::Center, Element::Clock) => clock_end(contents),
        // Icons have some space around them.
        (_, Element::Tray) => 15.0,
        // The first cell would otherwise reach into the cut corner.
        (_, Element::Desktops) => 30.0,
        _ => 19.0,
    }
}

fn trail(section: &Section, side: Side, contents: &BarContents) -> f32 {
    match (side, section.element) {
        (Side::Center, Element::Clock) => clock_end(contents),
        (_, Element::ControlCenter) => 5.0,
        (Side::Right, _) => 17.0,
        _ => 18.0,
    }
}

/// Both sides are the same, so that the time is in the middle of the screen.
fn clock_end(contents: &BarContents) -> f32 {
    if has_date(contents) { 18.0 } else { 13.0 }
}

/// The space in front of a section.
fn gap(sections: &[Section], index: usize) -> f32 {
    let section = &sections[index];
    let gap = if section.element == Element::Tray {
        GAP - 4.0
    } else {
        GAP
    };
    match index {
        0 => 0.0,
        1 => gap * section.reveal.min(sections[0].reveal),
        _ => gap * section.reveal,
    }
}

fn total(sections: &[Section], side: Side, contents: &BarContents) -> f32 {
    let (Some(first), Some(last)) = (sections.first(), sections.last()) else {
        return 0.0;
    };
    let gaps: f32 = (0..sections.len()).map(|index| gap(sections, index)).sum();
    let widths: f32 = sections.iter().map(|section| section.width).sum();
    lead(first, side, contents) + widths + gaps + trail(last, side, contents)
}

/// Sets the geometry of the sections of a group, and returns that of the group.
fn place(
    sections: &[Section],
    side: Side,
    start: f32,
    contents: &BarContents,
    geometry: &mut BarGeometry,
) -> BarGroup {
    let Some(first) = sections.first() else {
        return BarGroup::default();
    };
    let end = start + total(sections, side, contents);
    let mut x = start + lead(first, side, contents);
    let mut previous_end = x;
    for (index, section) in sections.iter().enumerate() {
        x += gap(sections, index);
        let content_end = x + section.width;
        let is_first = index == 0;
        let next = sections.get(index + 1);
        let touch_left = if is_first {
            start
        } else {
            previous_end + BOUNDARY
        };
        let touch_right = if next.is_none() {
            end
        } else {
            content_end + BOUNDARY
        };
        let edge = |is_outer: bool, straight: Side| match (is_outer, side == straight) {
            (false, _) => SLANTED,
            (true, true) => STRAIGHT,
            (true, false) => CUT,
        };
        *section_of(geometry, section.element) = BarSection {
            shown: true,
            x,
            width: section.width,
            count: section.count,
            left: if is_first { start } else { touch_left - LEAN },
            right: if next.is_none() {
                end
            } else {
                touch_right + LEAN
            },
            start_edge: edge(is_first, Side::Left),
            end_edge: edge(next.is_none(), Side::Right),
            touch_left,
            touch_right,
            divider_x: content_end + DIVIDER,
            // Appears late, when there is room for it.
            divider: next.map_or(0.0, |next| (next.reveal * 2.0 - 1.0).max(0.0)),
        };
        x = content_end;
        previous_end = content_end;
    }
    BarGroup {
        shown: true,
        left: start,
        right: end,
    }
}

fn section_of(geometry: &mut BarGeometry, element: Element) -> &mut BarSection {
    match element {
        Element::Apps => &mut geometry.apps,
        Element::Notifications => &mut geometry.notifications,
        Element::Desktops => &mut geometry.desktops,
        Element::Window => &mut geometry.window,
        Element::Clock => &mut geometry.clock,
        Element::Media => &mut geometry.media,
        Element::Tray => &mut geometry.tray,
        Element::System => &mut geometry.system,
        Element::ControlCenter => &mut geometry.status,
        Element::Activity => &mut geometry.activity,
        Element::KdeConnect => &mut geometry.kde_connect,
    }
}

/// The layout of one bar, which can be replaced.
#[derive(Clone)]
pub(crate) struct Arrangement(Rc<RefCell<Layout>>);

impl Arrangement {
    /// Without it, the bar would be empty.
    pub(crate) fn connect(bar: &TopBar) -> Self {
        let layout = Rc::new(RefCell::new(Layout::default()));
        bar.on_arrange({
            let layout = layout.clone();
            move |contents| layout.borrow().arrange(&contents)
        });
        Self(layout)
    }

    /// Returns whether that changes anything.
    pub(crate) fn set(&self, bar: &TopBar, layout: Layout) -> bool {
        if *self.0.borrow() == layout {
            return false;
        }
        self.0.replace(layout);
        // Makes Slint arrange everything again.
        bar.set_layout_revision(bar.get_layout_revision().wrapping_add(1));
        true
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
    }

    pub(crate) fn side(&self, element: Element) -> Option<Side> {
        self.0.borrow().side(element)
    }

    pub(crate) fn section(bar: &TopBar, element: Element) -> BarSection {
        section_of(&mut bar.get_geometry(), element).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contents(width: f32) -> BarContents {
        BarContents {
            width,
            count_width: 20.0,
            desktops: 5,
            window_reveal: 1.0,
            window_width: 200.0,
            icon_width: 28.0,
            date_width: 60.0,
            has_media: true,
            media_width: 180.0,
            tray: 6,
            meters: 4,
            activity_reveal: 1.0,
            activity_width: 40.0,
            status_width: 194.0,
            kde_connect_available: true,
            kde_connect_width: 60.0,
            ..BarContents::default()
        }
    }

    fn sections(geometry: &mut BarGeometry) -> Vec<(Element, BarSection)> {
        let mut sections: Vec<_> = Element::ALL
            .into_iter()
            .map(|element| (element, section_of(geometry, element).clone()))
            .filter(|(_, section)| section.shown)
            .collect();
        sections.sort_by(|(_, a), (_, b)| a.x.total_cmp(&b.x));
        sections
    }

    #[test]
    fn nothing_overlaps_in_any_order_and_width() {
        let mut orders = vec![Layout::default()];
        for shift in 0..Element::ALL.len() {
            for (left, center) in [(0, 0), (0, 1), (3, 3), (4, 5), (10, 10), (0, 10), (5, 9)] {
                let mut all = Element::ALL.to_vec();
                all.rotate_left(shift);
                orders.push(Layout([
                    all[..left].to_vec(),
                    all[left..center].to_vec(),
                    all[center..].to_vec(),
                ]));
            }
        }
        for layout in &orders {
            for width in [320.0, 700.0, 1024.0, 1600.0, 3840.0] {
                let mut geometry = layout.arrange(&contents(width));
                let sections = sections(&mut geometry);
                let place = |text: &str| format!("{text}, {width}: {layout:?}\n{sections:?}");
                for pair in sections.windows(2) {
                    let end = pair[0].1.x + pair[0].1.width;
                    // Even narrow bars show the time, which may leave no room for a gap.
                    assert!(
                        width < 700.0 || end + 30.0 <= pair[1].1.x,
                        "{}",
                        place("overlap")
                    );
                }
                for (_, section) in &sections {
                    let is_inside = section.x >= 0.0 && section.x + section.width <= width;
                    assert!(width < 700.0 || is_inside, "{}", place("outside"));
                }
                // The order is the chosen one.
                let shown: Vec<Element> = sections.iter().map(|(element, _)| *element).collect();
                let mut expected = layout.0.concat();
                expected.retain(|element| shown.contains(element));
                assert!(
                    width < 700.0 || shown == expected,
                    "{}",
                    place("wrong order")
                );
            }
        }
    }

    #[test]
    fn everything_fits_on_large_monitors() {
        let mut geometry = Layout::default().arrange(&contents(3840.0));
        assert_eq!(sections(&mut geometry).len(), 10);
        assert_eq!(geometry.clock.x + geometry.clock.width / 2.0, 1920.0);
        assert_eq!((geometry.left.left, geometry.right.right), (0.0, 3840.0));
        assert_eq!((geometry.desktops.count, geometry.tray.count), (5, 6));
        assert_eq!(geometry.system.count, 4);
    }

    #[test]
    fn kde_connect_fits_between_system_and_status_when_enabled_and_available() {
        let mut settings = config::Bar::default().completed();
        let mut contents = contents(3840.0);
        let arrange = |settings: &config::Bar, contents: &BarContents| {
            Layout::new(settings, "").arrange(contents)
        };
        assert!(!arrange(&settings, &contents).kde_connect.shown);

        settings.toggle(Element::KdeConnect, None);
        let geometry = arrange(&settings, &contents);
        assert!(geometry.kde_connect.shown);
        assert!(geometry.kde_connect.x > geometry.system.x);
        assert!(geometry.kde_connect.x < geometry.status.x);
        assert_eq!(geometry.kde_connect.width, contents.kde_connect_width);

        contents.kde_connect_available = false;
        assert!(!arrange(&settings, &contents).kde_connect.shown);
    }

    #[test]
    fn status_takes_the_room_it_needs() {
        let mut contents = contents(1600.0);
        let without = Layout::default().arrange(&contents);
        contents.status_width += 22.0;
        let with = Layout::default().arrange(&contents);
        assert_eq!(with.status.width, without.status.width + 22.0);
        assert_eq!(with.right.right, without.right.right);
    }

    #[test]
    fn hidden_elements_leave_no_gap() {
        let mut settings = config::Bar::default();
        settings.toggle(Element::Notifications, Some("DP-1"));
        settings.toggle(Element::Clock, None);
        let bar = |monitor| Layout::new(&settings, monitor).arrange(&contents(1600.0));
        let (first, second) = (bar("DP-1"), bar("DP-2"));
        assert!(!first.notifications.shown && second.notifications.shown);
        assert!(!first.clock.shown && !second.clock.shown && !first.center.shown);
        assert_eq!(first.desktops.x, first.apps.x + first.apps.width + GAP);
        assert_eq!(Layout::new(&settings, "DP-1").side(Element::Clock), None);
    }

    #[test]
    fn bars_can_be_disabled() {
        let mut settings = config::Bar::default();
        settings.monitors.entry("DP-1".into()).or_default().enabled = false;
        assert!(Layout::new(&settings, "DP-1").is_empty());
        assert_eq!(Layout::new(&settings, "DP-2"), Layout::default());
        settings.enabled = false;
        assert!(Layout::new(&settings, "DP-2").is_empty());
    }

    #[test]
    fn a_bar_can_be_empty() {
        let layout = Layout([Vec::new(), Vec::new(), Vec::new()]);
        let geometry = layout.arrange(&contents(1600.0));
        assert_eq!(geometry, BarGeometry::default());
    }
}
