//! Finds the fonts that are installed. Slint would use any other one if a font was missing.

use std::{
    collections::BTreeSet,
    process::{Command, Stdio},
    sync::LazyLock,
};

use crate::Theme;

/// The one in `ui/fonts`, which is always there.
pub(crate) const BUILT_IN: &str = "Rillway Tech";

/// The font for clocks, whose license does not allow to bundle it. The pattern is in
/// fontconfig's own format, because a name alone would end at the hyphen.
const CLOCK_PATTERN: &str = ":family=Digital-7 Mono";
/// Leaves out fonts that only contain symbols or other scripts.
const TEXT_PATTERN: &str = ":scalable=true:symbol=false:lang=en";

static HAS_CLOCK_FONT: LazyLock<bool> = LazyLock::new(|| !list(CLOCK_PATTERN).is_empty());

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

/// Returns the built-in font instead of one that is missing.
pub(crate) fn find(family: &str) -> &str {
    if family == BUILT_IN || INSTALLED.iter().any(|known| known == family) {
        family
    } else {
        BUILT_IN
    }
}

pub(crate) fn apply_clocks(theme: &Theme) {
    theme.set_lcd_clocks(*HAS_CLOCK_FONT);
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
        assert_eq!(find("There is no such font"), BUILT_IN);
        assert_eq!(find(BUILT_IN), BUILT_IN);
    }
}
