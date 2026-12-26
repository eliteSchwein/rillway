//! Finds the font for clocks. Its license does not allow to bundle it.

use std::{
    process::{Command, Stdio},
    sync::LazyLock,
};

use crate::Theme;

/// In fontconfig's own format, because a name alone would end at the hyphen.
const PATTERN: &str = ":family=Digital-7 Mono";

static IS_INSTALLED: LazyLock<bool> = LazyLock::new(|| {
    Command::new("fc-list")
        .args([PATTERN, "family"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| !output.stdout.is_empty())
});

/// Slint would use any other font of the system if it was missing.
pub(crate) fn apply(theme: &Theme) {
    theme.set_lcd_clocks(*IS_INSTALLED);
}
