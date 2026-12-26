//! The colors and the font of Rillway itself.

use slint::{Color, SharedString};

use crate::{Theme, fonts, palette::Rgb, theme::Scheme};

macro_rules! look {
    ($($color:ident: $get:ident, $set:ident;)*) => {
        #[derive(Clone, Debug, PartialEq)]
        pub(crate) struct Look {
            $($color: Color,)*
            font: SharedString,
        }

        impl Look {
            pub(crate) fn read(theme: &Theme) -> Self {
                Self { $($color: theme.$get(),)* font: theme.get_font() }
            }

            pub(crate) fn apply(&self, theme: &Theme) {
                $(theme.$set(self.$color);)*
                theme.set_font(self.font.clone());
            }
        }
    };
}

look! {
    red: get_red, set_red;
    red_muted: get_red_muted, set_red_muted;
    red_faint: get_red_faint, set_red_faint;
    cyan: get_cyan, set_cyan;
    text: get_text, set_text;
    text_muted: get_text_muted, set_text_muted;
    outline: get_outline, set_outline;
    surface: get_surface, set_surface;
    ink: get_ink, set_ink;
}

impl Look {
    /// Uses the colors of the wallpaper in the same roles. Yellow stays, because it warns.
    pub(crate) fn from_scheme(scheme: &Scheme) -> Option<Self> {
        let primary = Rgb::parse(&scheme.primary)?;
        let surface = Rgb::parse(&scheme.surface)?;
        let black = Rgb([0.0; 3]);
        let color = |color: Rgb| {
            let [r, g, b] = color.bytes();
            Color::from_rgb_u8(r, g, b)
        };
        Some(Self {
            red: color(primary),
            red_muted: color(surface.mix(primary, 0.6)),
            red_faint: color(surface.mix(primary, 0.22)),
            cyan: color(Rgb::parse(&scheme.tertiary)?),
            text: color(Rgb::parse(&scheme.text)?),
            text_muted: color(Rgb::parse(&scheme.muted_text)?),
            outline: color(surface.mix(primary, 0.3)),
            surface: color(surface.mix(black, 0.25)),
            ink: color(surface.mix(black, 0.55)),
            font: fonts::BUILT_IN.into(),
        })
    }

    pub(crate) fn with_font(self, family: &str) -> Self {
        Self {
            font: family.into(),
            ..self
        }
    }
}
