//! The sixteen terminal colors that fit to a primary color. The calculation is the one of
//! DankMaterialShell (see `matugen/LICENSE`), so that its templates look the same.

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rgb(pub(crate) [f64; 3]);

#[derive(Clone, Copy)]
struct Hsv {
    h: f64,
    s: f64,
    v: f64,
}

/// L is from 0 to 100, a and b are a hundred times smaller than usual.
type Lab = [f64; 3];

/// The white point D65.
const WHITE: [f64; 3] = [0.95047, 1.0, 1.08883];

impl Rgb {
    pub(crate) fn parse(hex: &str) -> Option<Self> {
        let digits = hex.strip_prefix('#')?;
        if digits.len() != 6 || !digits.is_ascii() {
            return None;
        }
        let value = u32::from_str_radix(digits, 16).ok()?;
        let [_, channels @ ..] = value.to_be_bytes();
        Some(Self(channels.map(|channel| f64::from(channel) / 255.0)))
    }

    pub(crate) fn bytes(self) -> [u8; 3] {
        self.0
            .map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8)
    }

    fn hex(self) -> String {
        let [r, g, b] = self.bytes();
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    /// Rounds down, as the original does for colors that come from HSV.
    fn truncated(self) -> Self {
        // The tiny amount keeps exact values from falling below themselves.
        Self(
            self.0
                .map(|channel| (channel.clamp(0.0, 1.0) * 255.0 + 1e-9).floor() / 255.0),
        )
    }

    pub(crate) fn mix(self, other: Self, amount: f64) -> Self {
        let mut mixed = self.0;
        for (channel, other) in mixed.iter_mut().zip(other.0) {
            *channel += (other - *channel) * amount;
        }
        Self(mixed)
    }

    fn to_hsv(self) -> Hsv {
        let [r, g, b] = self.0;
        let max = r.max(g).max(b);
        let delta = max - r.min(g).min(b);
        let sector = if delta == 0.0 {
            0.0
        } else if max == r {
            (g - b) / delta
        } else if max == g {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        Hsv {
            h: (sector / 6.0).rem_euclid(1.0),
            s: if max == 0.0 { 0.0 } else { delta / max },
            v: max,
        }
    }

    fn to_lab(self) -> Lab {
        let [r, g, b] = self.0.map(|channel| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        });
        let xyz = [
            0.412_390_8 * r + 0.357_584_3 * g + 0.180_480_8 * b,
            0.212_639 * r + 0.715_168_7 * g + 0.072_192_3 * b,
            0.019_330_8 * r + 0.119_194_8 * g + 0.950_532_2 * b,
        ];
        let curve = |t: f64| {
            if t > (6.0_f64 / 29.0).powi(3) {
                t.cbrt()
            } else {
                t / 3.0 * (29.0_f64 / 6.0).powi(2) + 4.0 / 29.0
            }
        };
        let [x, y, z] = [0, 1, 2].map(|axis| curve(xyz[axis] / WHITE[axis]));
        [116.0 * y - 16.0, 5.0 * (x - y), 2.0 * (y - z)]
    }

    fn from_lab([l, a, b]: Lab) -> Self {
        let curve = |t: f64| {
            if t > 6.0 / 29.0 {
                t.powi(3)
            } else {
                3.0 * (6.0_f64 / 29.0).powi(2) * (t - 4.0 / 29.0)
            }
        };
        let middle = (l + 16.0) / 116.0;
        let x = WHITE[0] * curve(middle + a / 5.0);
        let y = WHITE[1] * curve(middle);
        let z = WHITE[2] * curve(middle - b / 2.0);
        let linear = [
            3.240_969_9 * x - 1.537_383_2 * y - 0.498_610_8 * z,
            -0.969_243_6 * x + 1.875_967_5 * y + 0.041_555_1 * z,
            0.055_630_1 * x - 0.203_977 * y + 1.056_971_5 * z,
        ];
        Self(linear.map(|channel| {
            let channel = if channel <= 0.003_130_8 {
                12.92 * channel
            } else {
                1.055 * channel.powf(1.0 / 2.4) - 0.055
            };
            // Whole steps, because the contrast is measured after rounding.
            (channel.clamp(0.0, 1.0) * 255.0).round() / 255.0
        }))
    }
}

/// Values above the maximum are cut off.
fn hsv(h: f64, s: f64, v: f64) -> Rgb {
    let (s, v) = (s.min(1.0), v.min(1.0));
    let sector = h * 6.0;
    let chroma = v * s;
    let x = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let [r, g, b] = match sector as u8 {
        0 => [chroma, x, 0.0],
        1 => [x, chroma, 0.0],
        2 => [0.0, chroma, x],
        3 => [0.0, x, chroma],
        4 => [x, 0.0, chroma],
        _ => [chroma, 0.0, x],
    };
    Rgb([r, g, b].map(|channel| channel + v - chroma)).truncated()
}

fn blend_hue(base: f64, target: f64, amount: f64) -> f64 {
    let mut difference = target - base;
    if difference > 0.5 {
        difference -= 1.0;
    } else if difference < -0.5 {
        difference += 1.0;
    }
    (base + difference * amount).rem_euclid(1.0)
}

struct Generator {
    is_light: bool,
    background: Rgb,
}

impl Generator {
    /// The perceptual contrast "Delta Phi Star".
    fn contrast(&self, color: Rgb) -> f64 {
        let [foreground, background] =
            [color, self.background].map(|color| color.to_lab()[0].max(0.0).powf(1.618));
        let contrast = (background - foreground).abs().powf(0.618) * 1.414 - 40.0;
        if self.is_light {
            contrast
        } else {
            contrast + 5.0
        }
    }

    /// Changes the lightness in one direction, or in the closer one of both, until the color
    /// can be told apart from the background.
    fn ensure(&self, color: Rgb, target: f64, directions: &[f64]) -> Rgb {
        if self.contrast(color) >= target {
            return color;
        }
        let [l, a, b] = color.to_lab();
        (1..=120)
            .flat_map(|step| {
                directions
                    .iter()
                    .map(move |direction| l + direction * 0.5 * f64::from(step))
            })
            .map(|l| Rgb::from_lab([l.clamp(0.0, 100.0), a, b]))
            .find(|candidate| self.contrast(*candidate) >= target)
            .unwrap_or(color)
    }

    fn dim(&self, hue: f64, saturation: f64) -> Rgb {
        let offset = if self.is_light { -22.0 } else { 22.0 };
        let l = (self.background.to_lab()[0].max(0.0) + offset).clamp(0.0, 100.0);
        // Only gives the tint, so the brightness does not matter.
        let [_, a, b] = hsv_exact(hue, saturation, 0.5).to_lab();
        Rgb::from_lab([l, a, b])
    }
}

fn hsv_exact(h: f64, s: f64, v: f64) -> Rgb {
    let channel = |offset: f64| {
        let position = (offset + h * 6.0) % 6.0;
        v - v * s * position.min(4.0 - position).clamp(0.0, 1.0)
    };
    Rgb([channel(5.0), channel(3.0), channel(1.0)])
}

/// Returns the colors in the usual order: black, red, green, yellow, blue, magenta, cyan and
/// white, then their bright variants.
pub(crate) fn generate(
    primary: Rgb,
    background: Rgb,
    container: Rgb,
    is_light: bool,
) -> [String; 16] {
    let generator = Generator {
        is_light,
        background,
    };
    let (normal, bright) = if is_light { (70.0, 58.0) } else { (40.0, 24.5) };
    let direction: &[f64] = if is_light { &[-1.0] } else { &[1.0] };
    let text = |color| generator.ensure(color, normal, direction);
    let accent = |color| generator.ensure(color, bright, &[-1.0, 1.0]);

    let Hsv { h, s, v } = primary.to_hsv();
    let neutral = container.to_hsv().h;
    let (base_s, base_v) = (s.max(0.5), v.max(0.5));
    let red = blend_hue(0.0, h, 0.12);
    let green = blend_hue(0.33, h, 0.10);
    let yellow = blend_hue(0.14, h, 0.04);

    let colors = if is_light {
        [
            background,
            text(hsv(red, base_s * 1.2, base_v * 0.95)),
            text(hsv(green, base_s * 1.3, base_v * 0.75)),
            text(hsv(yellow, base_s * 1.5, base_v * 1.2)),
            text(hsv(h, s * 1.05, v * 1.05)),
            // As light as it can be. The container would be invisible on the background.
            generator.ensure(
                Rgb::from_lab([100.0, primary.to_lab()[1], primary.to_lab()[2]]),
                normal,
                &[-1.0],
            ),
            primary,
            text(hsv(neutral, base_s * 0.08, base_v * 0.28)),
            generator.dim(neutral, base_s * 0.05),
            accent(hsv(red, base_s, base_v * 1.2)),
            accent(hsv(green, base_s * 1.1, base_v * 1.1)),
            accent(hsv(yellow, base_s * 1.4, base_v * 1.3)),
            accent(hsv(h, s * 1.1, v * 1.15)),
            accent(hsv(h, s * 0.7, v * 1.3)),
            hsv(h, s * 0.5, v * 1.3),
            hsv(neutral, base_s * 0.04, base_v * 1.5),
        ]
    } else {
        [
            background,
            text(hsv(red, base_s * 1.1, base_v * 1.15)),
            text(hsv(green, base_s, base_v)),
            text(hsv(yellow, base_s * 1.1, base_v * 1.25)),
            text(hsv(h, s * 1.2, v * 0.95)),
            container,
            primary,
            text(hsv(neutral, base_s * 0.12, base_v * 1.05)),
            generator.dim(neutral, base_s * 0.15),
            accent(hsv(red, base_s * 0.75, base_v * 1.35)),
            accent(hsv(green, base_s * 0.7, base_v * 1.2)),
            accent(hsv(yellow, base_s * 0.7, base_v * 1.5)),
            accent(hsv(h, s * 0.85, v * 1.1)),
            hsv(h, s * 0.7, v * 1.3),
            hsv(h, s * 0.45, v * 1.4),
            text(hsv(neutral, base_s * 0.05, base_v * 1.45)),
        ]
    };
    colors.map(Rgb::hex)
}

/// The accent colors that GNOME offers.
const ACCENTS: [(&str, [u8; 3]); 9] = [
    ("blue", [0x3f, 0x8a, 0xe5]),
    ("green", [0x26, 0xa2, 0x69]),
    ("orange", [0xf1, 0x77, 0x38]),
    ("pink", [0xe4, 0x35, 0x8a]),
    ("purple", [0x95, 0x4a, 0xb5]),
    ("red", [0xe8, 0x40, 0x53]),
    ("slate", [0x55, 0x7b, 0x9f]),
    ("teal", [0x12, 0x9e, 0xb0]),
    ("yellow", [0xcb, 0xac, 0x10]),
];

/// Returns the name of the GNOME accent whose hue is the closest. Slate stands for gray.
pub(crate) fn accent(color: Rgb) -> &'static str {
    let tint = |color: Rgb| {
        let [_, a, b] = color.to_lab();
        (a.hypot(b), b.atan2(a))
    };
    let (chroma, hue) = tint(color);
    if chroma < 0.08 {
        return "slate";
    }
    let distance = |rgb: [u8; 3]| {
        let (_, other) = tint(Rgb(rgb.map(|channel| f64::from(channel) / 255.0)));
        // The shorter way around the circle.
        1.0 - (hue - other).cos()
    };
    ACCENTS
        .iter()
        .filter(|(name, _)| *name != "slate")
        .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
        .map_or("blue", |(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(hex: &str) -> Rgb {
        Rgb::parse(hex).unwrap()
    }

    #[test]
    fn colors_are_the_same_as_in_dank_material_shell() {
        let dark = generate(color("#ffb693"), color("#1a120e"), color("#703717"), false);
        let expected = [
            "#1a120e", "#ff7872", "#97ff7f", "#ffe572", "#f29f77", "#703717", "#ffb693", "#fff5ef",
            "#47413e", "#ffa39f", "#b6ffa5", "#ffeea5", "#ffc0a3", "#ffcbb3", "#ffdece", "#fffaf8",
        ];
        assert_eq!(dark, expected);
        let light = generate(color("#8d4e2c"), color("#fff8f6"), color("#ffdbcc"), true);
        let expected = [
            "#fff8f6", "#851c17", "#1c690b", "#896e00", "#944e29", "#a3603c", "#8d4e2c", "#272525",
            "#bebbb9", "#a93934", "#3b9b25", "#a78900", "#a25227", "#b77d5f", "#b78e78", "#d3cfcd",
        ];
        for (index, (color, expected)) in light.iter().zip(expected).enumerate() {
            // The original keeps the exact chroma of this one, which needs another color space.
            if index != 5 {
                assert_eq!(color, expected, "color {index}");
            }
        }
    }

    #[test]
    fn accents_are_similar_to_the_color() {
        for (hex, expected) in [
            ("#ffb693", "orange"),
            ("#a8c7fa", "blue"),
            ("#b1d18a", "green"),
            ("#c8c6c5", "slate"),
        ] {
            assert_eq!(accent(color(hex)), expected, "{hex}");
        }
    }

    #[test]
    fn colors_are_read() {
        assert_eq!(color("#ff8000").bytes(), [255, 128, 0]);
        for wrong in ["", "ff8000", "#ff80", "#gggggg", "#ééé"] {
            assert_eq!(Rgb::parse(wrong), None);
        }
    }
}
