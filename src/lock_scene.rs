//! Where everything is on the lock screen, and how it moves there: the desktop tilts, and its
//! layers rise above each other.

use std::time::Duration;

pub(crate) const LOCK_TIME: Duration = Duration::from_millis(1100);
pub(crate) const UNLOCK_TIME: Duration = Duration::from_millis(650);

/// The size of the panel on a screen with 1920 x 1080 pixels.
pub(crate) const PANEL_SIZE: (f32, f32) = (520.0, 608.0);
pub(crate) const LABEL_SIZE: (f32, f32) = (176.0, 30.0);
/// How many windows get a level of their own. All older ones share the lowest.
pub(crate) const WINDOW_LEVELS: usize = 7;

/// Where one pixel to the right and one pixel down of the desktop are on the tilted one.
const RIGHT: Point = Point(0.329, -0.147);
const DOWN: Point = Point(0.276, 0.173);
/// The share of the screen that the layers can use.
const LEFT_EDGE: f32 = 0.4;
const RIGHT_EDGE: f32 = 0.892;
const HEIGHT_LIMIT: f32 = 0.84;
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

/// In pixels of the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl Area {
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
}

impl Pose {
    pub(crate) fn new(progress: f32) -> Self {
        let part = |from: f32, to: f32| ((progress - from) / (to - from)).clamp(0.0, 1.0);
        Self {
            tilt: ease(part(0.0, 0.68)),
            rise: ease(part(0.2, 0.86)),
            panel: part(0.42, 0.95),
            labels: part(0.6, 1.0),
        }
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
    scale: f32,
    /// How far each level is above the previous one.
    gap: f32,
    /// Where the middle of the lowest level is.
    middle: Point,
}

impl Layout {
    /// `size` is in pixels, of which `scale` belong to one of the desktop.
    pub(crate) fn new(size: (i32, i32), scale: f32, levels: usize) -> Self {
        let (width, height) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let unit = scale * unit(width / scale, height / scale);
        let steps = levels.saturating_sub(1) as f32;
        // The size of the tilted desktop without any scaling.
        let tilted = (
            RIGHT.0 * width + DOWN.0 * height,
            -RIGHT.1 * width + DOWN.1 * height,
        );
        // Leaves room for the labels, which do not shrink as much as the screen.
        let right_edge = (width * RIGHT_EDGE).min(width - (LABEL_SIZE.0 + 26.0) * unit);
        let left_edge = (width * LEFT_EDGE).max((96.0 + 480.0 + 60.0) * unit.min(width / 1920.0));
        let room = (right_edge - left_edge).max(1.0);
        let gap = (0.098 * height).min(0.36 * height / steps.max(1.0));
        let scale = (room / tilted.0).min((HEIGHT_LIMIT * height - steps * gap) / tilted.1);
        Self {
            size: (width, height),
            unit,
            scale,
            gap,
            middle: Point(
                right_edge - tilted.0 * scale / 2.0,
                height / 2.0 + steps * gap / 2.0,
            ),
        }
    }

    /// Where a point of the desktop is.
    fn place(&self, point: Point, level: usize, pose: &Pose) -> Point {
        let center = Point(self.size.0 / 2.0, self.size.1 / 2.0);
        let offset = point.plus(center.times(-1.0));
        let right = Point(1.0, 0.0).toward(RIGHT.times(self.scale), pose.tilt);
        let down = Point(0.0, 1.0).toward(DOWN.times(self.scale), pose.tilt);
        let rise = Point(0.0, -self.gap * level as f32 * pose.rise);
        center
            .toward(self.middle, pose.tilt)
            .plus(right.times(offset.0))
            .plus(down.times(offset.1))
            .plus(rise)
    }

    pub(crate) fn corners(&self, area: &Area, level: usize, pose: &Pose) -> Corners {
        area.corners().map(|point| self.place(point, level, pose))
    }

    /// The whole desktop on a level.
    pub(crate) fn plane(&self, level: usize, pose: &Pose) -> Corners {
        self.corners(&self.screen(), level, pose)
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
        let corner = self.plane(level, pose)[3];
        let area = Area {
            x: (corner.0 + 26.0 * self.unit).round(),
            y: (corner.1 - size.1 as f32 / 2.0).round(),
            width: size.0 as f32,
            height: size.1 as f32,
        };
        let start = Point(corner.0 + 3.0 * self.unit, corner.1);
        (
            area,
            self.line(start, Point(area.x + 4.0 * self.unit, corner.1)),
        )
    }

    /// The lines that connect the corners of two levels. The one at the back is hidden.
    pub(crate) fn posts(&self, level: usize, pose: &Pose) -> [Corners; 3] {
        let (from, to) = (self.plane(level, pose), self.plane(level + 1, pose));
        [0, 2, 3].map(|corner| self.line(from[corner], to[corner]))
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
            let corners = layout.corners(&window, 3, &Pose::new(0.0));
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
                let mut previous = f32::MAX;
                for level in 0..levels {
                    let (label, _) = layout.label(level, pixels(LABEL_SIZE), &pose);
                    let context = format!("{size:?} with {levels} levels: {label:?}");
                    assert!(label.x + label.width <= size.0 as f32 + 1.0, "{context}");
                    // Labels do not cover each other.
                    assert!(label.y + label.height <= previous, "{context}");
                    previous = label.y;
                    for corner in layout.plane(level, &pose) {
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
    fn layers_move_without_jumps() {
        let layout = Layout::new((1920, 1080), 1.0, 4);
        let corner = |step: i32| layout.plane(3, &Pose::new(step as f32 / 200.0))[1];
        for step in 0..200 {
            let (from, to) = (corner(step), corner(step + 1));
            assert!((to.0 - from.0).hypot(to.1 - from.1) < 40.0, "step {step}");
        }
    }
}
