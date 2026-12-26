//! Where everything is on the lock screen, and how it moves there: the desktop tilts, and its
//! layers rise above each other.

use std::time::Duration;

pub(crate) const LOCK_TIME: Duration = Duration::from_millis(1100);
pub(crate) const UNLOCK_TIME: Duration = Duration::from_millis(650);

/// The size of the panel on a screen with 1920 x 1080 pixels.
pub(crate) const PANEL_SIZE: (f32, f32) = (520.0, 560.0);
pub(crate) const LABEL_SIZE: (f32, f32) = (176.0, 30.0);
/// How many windows get a level of their own. All older ones share the lowest.
pub(crate) const WINDOW_LEVELS: usize = 7;

/// How the desktop is turned: its right edge comes closer, and it is seen from slightly above.
const YAW: f32 = 0.60;
const PITCH: f32 = 0.20;
/// How far the camera moves around that, and how many seconds that takes.
const SWAY: (f32, f32) = (0.045, 0.018);
const SWAY_TIME: (f32, f32) = (17.0, 11.0);
/// The following distances are shares of the height of the desktop. This is how far away the
/// camera is.
const DISTANCE: f32 = 2.6;
const MAX_GAP: f32 = 0.34;
const MAX_DEPTH: f32 = 1.15;
/// Where the street is that reflects the layers, below the upper edge.
const STREET: f32 = 1.05;
/// The share of the screen that the layers can use.
const LEFT_EDGE: f32 = 0.37;
const RIGHT_EDGE: f32 = 0.885;
const HEIGHT_LIMIT: f32 = 0.8;
/// Smaller text would not be readable.
const MIN_UNIT: f32 = 0.6;
/// How much of the additional size of large screens the text and the panel use. They would be
/// huge if they grew as much as the screen.
const GROWTH: f32 = 0.35;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Point(pub(crate) f32, pub(crate) f32);

impl Point {
    fn plus(self, other: Self) -> Self {
        Self(self.0 + other.0, self.1 + other.1)
    }

    fn times(self, factor: f32) -> Self {
        Self(self.0 * factor, self.1 * factor)
    }

    fn toward(self, other: Self, progress: f32) -> Self {
        self.times(1.0 - progress).plus(other.times(progress))
    }
}

/// Top left, top right, bottom left, bottom right.
pub(crate) type Corners = [Point; 4];

/// Something that can be seen from the side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Quad {
    pub(crate) corners: Corners,
    /// How far away each corner is, where 1 is the distance of the screen.
    pub(crate) depths: [f32; 4],
}

impl From<Corners> for Quad {
    /// Is as far away as the screen.
    fn from(corners: Corners) -> Self {
        Self {
            corners,
            depths: [1.0; 4],
        }
    }
}

/// In pixels of the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl Area {
    pub(crate) fn grown(self, by: f32) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            width: self.width + 2.0 * by,
            height: self.height + 2.0 * by,
        }
    }

    pub(crate) fn corners(&self) -> Corners {
        let (right, bottom) = (self.x + self.width, self.y + self.height);
        [
            Point(self.x, self.y),
            Point(right, self.y),
            Point(self.x, bottom),
            Point(right, bottom),
        ]
    }
}

/// How far each part of the animation is, from 0 (the desktop) to 1 (the lock screen).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pose {
    tilt: f32,
    rise: f32,
    /// How much of the panel is there.
    pub(crate) panel: f32,
    labels: f32,
    /// How far the camera is moved to the side and up.
    sway: (f32, f32),
}

impl Pose {
    pub(crate) fn new(progress: f32) -> Self {
        let part = |from: f32, to: f32| ((progress - from) / (to - from)).clamp(0.0, 1.0);
        Self {
            tilt: ease(part(0.0, 0.68)),
            rise: ease(part(0.2, 0.86)),
            panel: part(0.42, 0.95),
            labels: part(0.6, 1.0),
            sway: (0.0, 0.0),
        }
    }

    /// Moves the camera a little, depending on the time in seconds.
    pub(crate) fn swaying(self, time: f32) -> Self {
        let turn = |period: f32| (time / period * std::f32::consts::TAU).sin();
        Self {
            sway: (SWAY.0 * turn(SWAY_TIME.0), SWAY.1 * turn(SWAY_TIME.1)),
            ..self
        }
    }

    /// How fast everything changes at the moment, from 0 to 1.
    pub(crate) fn haste(&self) -> f32 {
        4.0 * self.tilt * (1.0 - self.tilt)
    }

    /// Whether the layers are apart, which makes everything visible that belongs to that.
    pub(crate) fn detail(&self) -> f32 {
        self.rise
    }

    pub(crate) fn tilt(&self) -> f32 {
        self.tilt
    }

    /// The labels appear one after the other, from the bottom.
    pub(crate) fn label(&self, level: usize, levels: usize) -> f32 {
        let delay = 0.5 * level as f32 / levels.max(1) as f32;
        ((self.labels - delay) / 0.5).clamp(0.0, 1.0)
    }
}

/// The size of one pixel of the design on a desktop of this size.
pub(crate) fn unit(width: f32, height: f32) -> f32 {
    let fitting = (width / 1920.0).min(height / 1080.0);
    if fitting > 1.0 {
        1.0 + (fitting - 1.0) * GROWTH
    } else {
        fitting.max(MIN_UNIT)
    }
}

/// Slow at both ends.
fn ease(progress: f32) -> f32 {
    if progress < 0.5 {
        4.0 * progress.powi(3)
    } else {
        1.0 - (2.0 - 2.0 * progress).powi(3) / 2.0
    }
}

/// The places on a screen of a given size, with a given number of levels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    size: (f32, f32),
    /// The size of one pixel of the design.
    pub(crate) unit: f32,
    /// The size of the turned desktop compared to the real one.
    scale: f32,
    /// How far each level is in front of the previous one, as a share of the height.
    gap: f32,
    /// Where the middle of the lowest level is.
    middle: Point,
    /// Where the labels start.
    labels: Point,
}

impl Layout {
    /// `size` is in pixels, of which `scale` belong to one of the desktop.
    pub(crate) fn new(size: (i32, i32), scale: f32, levels: usize) -> Self {
        let (width, height) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let unit = scale * unit(width / scale, height / scale);
        // Leaves room for the labels, which do not shrink as much as the screen.
        let right_edge = (width * RIGHT_EDGE).min(width - (LABEL_SIZE.0 + 26.0) * unit);
        let left_edge = (width * LEFT_EDGE).max((96.0 + 480.0 + 40.0) * unit.min(width / 1920.0));
        let steps = levels.saturating_sub(1);
        let mut layout = Self {
            size: (width, height),
            unit,
            scale: 1.0,
            gap: MAX_GAP.min(MAX_DEPTH / steps.max(1) as f32),
            middle: Point(0.0, 0.0),
            labels: Point(0.0, 0.0),
        };
        // Measures how large it is without any scaling, which changes all lengths equally.
        let pose = Pose::new(1.0);
        let corners = [0, steps].map(|level| layout.plane(level, &pose).corners);
        let corners = corners.as_flattened();
        let range = |part: fn(&Point) -> f32| {
            let values = || corners.iter().map(part);
            (
                values().fold(f32::INFINITY, f32::min),
                values().fold(f32::NEG_INFINITY, f32::max),
            )
        };
        let (left, right) = range(|point| point.0);
        let (top, bottom) = range(|point| point.1);
        let room = (right_edge - left_edge).max(1.0);
        layout.scale = (room / (right - left)).min(HEIGHT_LIMIT * height / (bottom - top));
        layout.middle = Point(
            right_edge - right * layout.scale,
            (height - (top + bottom) * layout.scale) / 2.0,
        );
        layout.labels = Point(
            right_edge + 26.0 * unit,
            layout.plane(0, &pose).corners[1].1,
        );
        layout
    }

    /// Where a point of the desktop is, and how far away.
    fn place(&self, point: Point, level: usize, pose: &Pose) -> (Point, f32) {
        let height = self.size.1;
        let center = Point(self.size.0 / 2.0, height / 2.0);
        let (x, y) = ((point.0 - center.0) / height, (point.1 - center.1) / height);
        let z = -self.gap * level as f32 * pose.rise;
        let (yaw_sin, yaw_cos) = ((YAW + pose.sway.0) * pose.tilt).sin_cos();
        let (pitch_sin, pitch_cos) = ((PITCH + pose.sway.1) * pose.tilt).sin_cos();
        let (x, z) = (x * yaw_cos + z * yaw_sin, z * yaw_cos - x * yaw_sin);
        let (y, z) = (y * pitch_cos - z * pitch_sin, z * pitch_cos + y * pitch_sin);
        let depth = 1.0 + z / DISTANCE;
        let scale = height * (1.0 + (self.scale - 1.0) * pose.tilt) / depth;
        let middle = center.toward(self.middle, pose.tilt);
        (middle.plus(Point(x, y).times(scale)), depth)
    }

    pub(crate) fn quad(&self, area: &Area, level: usize, pose: &Pose) -> Quad {
        let places = area.corners().map(|point| self.place(point, level, pose));
        Quad {
            corners: places.map(|(point, _)| point),
            depths: places.map(|(_, depth)| depth),
        }
    }

    /// The reflection of an area on the street.
    pub(crate) fn reflection(&self, area: &Area, level: usize, pose: &Pose) -> Quad {
        let mirrored = Area {
            y: 2.0 * STREET * self.size.1 - area.y,
            height: -area.height,
            ..*area
        };
        self.quad(&mirrored, level, pose)
    }

    /// The whole desktop on a level.
    pub(crate) fn plane(&self, level: usize, pose: &Pose) -> Quad {
        self.quad(&self.screen(), level, pose)
    }

    pub(crate) fn screen(&self) -> Area {
        Area {
            x: 0.0,
            y: 0.0,
            width: self.size.0,
            height: self.size.1,
        }
    }

    /// `size` is in pixels.
    pub(crate) fn panel(&self, size: (u32, u32)) -> Area {
        // Whole pixels keep the text sharp.
        Area {
            x: (self.size.0 * 0.05).round(),
            y: ((self.size.1 - size.1 as f32) / 2.0).round(),
            width: size.0 as f32,
            height: size.1 as f32,
        }
    }

    /// The label of a level, right of the layers, and the line that leads to it.
    pub(crate) fn label(&self, level: usize, size: (u32, u32), pose: &Pose) -> (Area, Corners) {
        let height = size.1 as f32;
        // Whole pixels keep the text sharp.
        let area = Area {
            x: self.labels.0.round(),
            y: (self.labels.1 + level as f32 * (height + 12.0 * self.unit)).round(),
            width: size.0 as f32,
            height,
        };
        let end = Point(area.x + 4.0 * self.unit, area.y + height / 2.0);
        (area, self.line(self.plane(level, pose).corners[1], end))
    }

    /// The lines that connect the corners of two levels. The one that is hidden is left out.
    pub(crate) fn posts(&self, level: usize, pose: &Pose) -> [Corners; 3] {
        let from = self.plane(level, pose).corners;
        let to = self.plane(level + 1, pose).corners;
        [0, 1, 3].map(|corner| self.line(from[corner], to[corner]))
    }

    fn line(&self, from: Point, to: Point) -> Corners {
        let length = (to.0 - from.0).hypot(to.1 - from.1).max(f32::EPSILON);
        let half = self.unit.max(1.0) * 0.75 / length;
        let side = Point(-(to.1 - from.1) * half, (to.0 - from.0) * half);
        [
            from.plus(side.times(-1.0)),
            to.plus(side.times(-1.0)),
            from.plus(side),
            to.plus(side),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(i32, i32); 4] = [(3840, 2160), (1920, 1080), (1024, 600), (1440, 2560)];

    #[test]
    fn the_animation_begins_with_the_desktop() {
        for size in SIZES {
            let layout = Layout::new(size, 1.0, 5);
            let window = Area {
                x: 100.0,
                y: 50.0,
                width: 300.0,
                height: 200.0,
            };
            let corners = layout.quad(&window, 3, &Pose::new(0.0)).corners;
            for (corner, expected) in corners.iter().zip(window.corners()) {
                assert!((corner.0 - expected.0).abs() < 0.01, "{corners:?}");
                assert!((corner.1 - expected.1).abs() < 0.01, "{corners:?}");
            }
            assert_eq!(Pose::new(0.0).panel, 0.0);
            assert_eq!(Pose::new(0.0).label(0, 5), 0.0);
        }
    }

    #[test]
    fn everything_fits_on_the_screen() {
        let pose = Pose::new(1.0);
        assert_eq!((pose.panel, pose.label(8, 9)), (1.0, 1.0));
        for size in SIZES {
            for levels in 1..=WINDOW_LEVELS + 2 {
                let layout = Layout::new(size, 1.0, levels);
                let pixels = |size: (f32, f32)| {
                    let scaled = |length: f32| (length * layout.unit).round() as u32;
                    (scaled(size.0), scaled(size.1))
                };
                let panel = layout.panel(pixels(PANEL_SIZE));
                let mut previous = 0.0;
                for level in 0..levels {
                    let (label, _) = layout.label(level, pixels(LABEL_SIZE), &pose);
                    let context = format!("{size:?} with {levels} levels: {label:?}");
                    assert!(label.x + label.width <= size.0 as f32 + 1.0, "{context}");
                    // Labels do not cover each other.
                    assert!(label.y >= previous, "{context}");
                    previous = label.y + label.height;
                    assert!(previous <= size.1 as f32, "{context}");
                    for corner in layout.plane(level, &pose).corners {
                        assert!(corner.0 >= panel.x + panel.width - 60.0, "{context}");
                        assert!(corner.0 <= label.x, "{context}");
                        assert!((0.0..=size.1 as f32).contains(&corner.1), "{context}");
                    }
                }
            }
        }
    }

    #[test]
    fn large_screens_do_not_get_huge_text() {
        let unit = |size, scale| Layout::new(size, scale, 4).unit;
        assert_eq!(unit((1920, 1080), 1.0), 1.0);
        assert!((unit((3840, 2160), 1.0) - 1.35).abs() < 0.001);
        // Has as much room as a small screen, only with more pixels.
        assert_eq!(unit((3840, 2160), 2.0), 2.0);
        assert_eq!(unit((1024, 600), 1.0), MIN_UNIT);
    }

    #[test]
    fn higher_layers_are_closer() {
        let layout = Layout::new((1920, 1080), 1.0, 4);
        let depth = |level, progress| layout.plane(level, &Pose::new(progress)).depths;
        for level in 0..3 {
            for (back, front) in depth(level, 1.0).iter().zip(depth(level + 1, 1.0)) {
                assert!(*back > front && front > 0.1);
            }
        }
        assert_eq!(depth(3, 0.0), [1.0; 4]);
    }

    #[test]
    fn the_camera_only_moves_around_the_layers() {
        let layout = Layout::new((1920, 1080), 1.0, 4);
        let corner = |progress, time| {
            let pose = Pose::new(progress).swaying(time);
            layout.plane(0, &pose).corners[1]
        };
        let (still, moved) = (corner(1.0, 0.0), corner(1.0, 4.0));
        let distance = (still.0 - moved.0).hypot(still.1 - moved.1);
        assert!((1.0..40.0).contains(&distance), "{distance}");
        // The desktop itself must not jump when the animation starts.
        assert_eq!(corner(0.0, 0.0), corner(0.0, 4.0));
    }

    #[test]
    fn layers_move_without_jumps() {
        let layout = Layout::new((1920, 1080), 1.0, 4);
        let corner = |step: i32| layout.plane(3, &Pose::new(step as f32 / 200.0)).corners[1];
        for step in 0..200 {
            let (from, to) = (corner(step), corner(step + 1));
            assert!((to.0 - from.0).hypot(to.1 - from.1) < 40.0, "step {step}");
        }
    }
}
