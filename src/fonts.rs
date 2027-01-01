//! Finds the fonts that are installed. Slint would use any other one if a font was missing.

use std::{
    collections::BTreeSet,
    process::{Command, Stdio},
    sync::LazyLock,
};

use slint::{
    SharedString,
    fontique_012::{fontique::GenericFamily, shared_collection},
};

use crate::{Theme, config};

/// The one in `ui/fonts`, which is always there.
pub(crate) const BUILT_IN: &str = "Rillway Tech";

/// The usual one for clocks, whose license does not allow to bundle it.
pub(crate) const DIGITAL: &str = "Digital-7";
/// The clocks use its variant with equally wide digits. The pattern is in fontconfig's own
/// format, because a name alone would end at the hyphen.
const DIGITAL_PATTERN: &str = ":family=Digital-7 Mono";
/// Leaves out fonts that only contain symbols or other scripts.
const TEXT_PATTERN: &str = ":scalable=true:symbol=false:lang=en";

static HAS_DIGITAL: LazyLock<bool> = LazyLock::new(|| !list(DIGITAL_PATTERN).is_empty());

static INSTALLED: LazyLock<Vec<String>> = LazyLock::new(|| sort(&list(TEXT_PATTERN)));

/// One family per line. Empty if fontconfig is missing.
fn list(pattern: &str) -> String {
    Command::new("fc-list")
        .args(["--format", "%{family[0]}\n", pattern])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default()
}

/// The built-in font comes first. Names that begin with a dot are meant to be hidden.
fn sort(families: &str) -> Vec<String> {
    let names: BTreeSet<(String, &str)> = families
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.starts_with('.') && *name != BUILT_IN)
        .map(|name| (name.to_lowercase(), name))
        .collect();
    std::iter::once(BUILT_IN)
        .chain(names.into_iter().map(|(_, name)| name))
        .map(String::from)
        .collect()
}

/// The families to choose from, as they were at the first call.
pub(crate) fn installed() -> &'static [String] {
    &INSTALLED
}

/// The fonts to use, without those that are missing.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fonts {
    pub(crate) text: SharedString,
    pub(crate) clocks: SharedString,
}

impl Default for Fonts {
    fn default() -> Self {
        Self::find(&config::Font::default())
    }
}

impl Fonts {
    /// The built-in font replaces the one of the text, which replaces the one of the clocks.
    pub(crate) fn find(wanted: &config::Font) -> Self {
        let text = if is_installed(&wanted.family) {
            &wanted.family
        } else {
            BUILT_IN
        };
        let clocks = if is_installed(&wanted.clocks) {
            &wanted.clocks
        } else {
            text
        };
        Self {
            text: text.into(),
            clocks: clocks.into(),
        }
    }

    pub(crate) fn apply(&self, theme: &Theme) {
        theme.set_font(self.text.clone());
        theme.set_clock_font(self.clocks.clone());
        // All variants have the same wrong height.
        theme.set_lcd_clocks(self.clocks.starts_with(DIGITAL));
    }
}

pub(crate) fn is_installed(family: &str) -> bool {
    match family {
        BUILT_IN => true,
        DIGITAL => *HAS_DIGITAL,
        _ => INSTALLED.iter().any(|known| known == family),
    }
}

/// Resolves the generic family to a name that Slint can use in a Text element.
pub(crate) fn monospace_family() -> SharedString {
    let mut fonts = shared_collection();
    let family = fonts.generic_families(GenericFamily::Monospace).next();
    family
        .and_then(|id| fonts.family_name(id))
        .unwrap_or(BUILT_IN)
        .into()
}

/// Other fonts also contain some emojis, but only as outlines. Slint would look there first.
/// Has to be called once per thread, after Slint got its platform.
pub(crate) fn prefer_colored_emojis() {
    let mut fonts = shared_collection();
    let emojis = fonts.generic_families(GenericFamily::Emoji);
    let usual = emojis.collect::<Vec<_>>();
    // The first ones that Slint asks after the font of a text.
    let others = fonts.generic_families(GenericFamily::SystemUi);
    let all: Vec<_> = usual
        .into_iter()
        .chain(others.collect::<Vec<_>>())
        .collect();
    fonts.set_generic_families(GenericFamily::SystemUi, all.into_iter());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_are_sorted_behind_the_built_in_one() {
        assert_eq!(
            sort("Zed\nadwaita\n\n.Hidden\nZed\nRillway Tech\nBarlow\n"),
            [BUILT_IN, "adwaita", "Barlow", "Zed"]
        );
        assert_eq!(sort(""), [BUILT_IN]);
    }

    #[test]
    fn missing_fonts_are_replaced() {
        let find = |family: &str, clocks: &str| {
            let fonts = Fonts::find(&config::Font {
                family: family.into(),
                clocks: clocks.into(),
            });
            (fonts.text.to_string(), fonts.clocks.to_string())
        };
        let built_in = || (BUILT_IN.to_owned(), BUILT_IN.to_owned());
        assert_eq!(find("No such font", "Neither this"), built_in());
        assert_eq!(find(BUILT_IN, BUILT_IN), built_in());
    }
}
