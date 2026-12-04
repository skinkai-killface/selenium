//! Material 3 (Material You) TrueColor palette, rounded pill helpers, and icons.

use std::env;
use std::fmt::Write;

pub const RESET: &str = "\x1b[0m";
pub const UNDERLINE: &str = "\x1b[4m";

pub const PILL_LEFT: &str = "\u{E0B6}"; // 
pub const PILL_RIGHT: &str = "\u{E0B4}"; // 
pub const ICON_DIR: &str = "\u{E5FF}"; // 
pub const ICON_GIT: &str = "\u{E725}"; // 
pub const ICON_CLOCK: &str = "\u{F017}"; // 
pub const ICON_SEARCH: &str = "\u{F002}"; // 
pub const ICON_JOBS: &str = "\u{F013}"; // 
pub const ICON_ERR: &str = "✗";

pub fn nerd_font_enabled() -> bool {
    env::var_os("SELENIUM_NERD_FONT").is_none_or(|v| v != "0")
}

pub fn one_line_prompt() -> bool {
    env::var_os("SELENIUM_PROMPT_STYLE").is_some_and(|v| v == "one_line")
}

pub fn autocd_enabled() -> bool {
    env::var_os("SELENIUM_AUTOCD").is_none_or(|v| v != "0")
}

pub fn icon_dir() -> &'static str {
    if nerd_font_enabled() { ICON_DIR } else { "~" }
}

pub fn icon_git() -> &'static str {
    if nerd_font_enabled() { ICON_GIT } else { "●" }
}

pub fn icon_clock() -> &'static str {
    if nerd_font_enabled() {
        ICON_CLOCK
    } else {
        "◷"
    }
}

pub fn icon_search() -> &'static str {
    if nerd_font_enabled() {
        ICON_SEARCH
    } else {
        "⌕"
    }
}

pub fn icon_jobs() -> &'static str {
    if nerd_font_enabled() {
        ICON_JOBS
    } else {
        "⚙"
    }
}

/// RGB color triplet for TrueColor ANSI sequences and pill caps.
#[derive(Debug, Clone, Copy)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn push_fg(self, out: &mut String) {
        let _ = write!(out, "\x1b[38;2;{};{};{}m", self.0, self.1, self.2);
    }

    pub fn push_bg(self, out: &mut String) {
        let _ = write!(out, "\x1b[48;2;{};{};{}m", self.0, self.1, self.2);
    }
}

/// Renders a Material You 3 tonal pill (`<content>` with Nerd Font, or clean container).
pub fn push_pill(out: &mut String, bg: Rgb, fg: Rgb, content: &str) {
    let nerd = nerd_font_enabled();
    if nerd {
        bg.push_fg(out);
        out.push_str(PILL_LEFT);
    }
    bg.push_bg(out);
    fg.push_fg(out);
    out.push(' ');
    out.push_str(content);
    out.push(' ');
    out.push_str(RESET);
    if nerd {
        bg.push_fg(out);
        out.push_str(PILL_RIGHT);
        out.push_str(RESET);
    }
}

// Material 3 Dark Tonal Palette
pub const PRIMARY_RGB: Rgb = Rgb(208, 188, 255); // #D0BCFF
pub const PRIMARY_CONTAINER_RGB: Rgb = Rgb(62, 52, 99); // #3E3463
pub const ON_PRIMARY_CONTAINER_RGB: Rgb = Rgb(234, 221, 255); // #EADDFF

pub const SECONDARY_CONTAINER_RGB: Rgb = Rgb(44, 65, 72); // #2C4148
pub const ON_SECONDARY_CONTAINER_RGB: Rgb = Rgb(174, 226, 221); // #AEE2DD

pub const TERTIARY_CONTAINER_RGB: Rgb = Rgb(71, 56, 36); // #473824
pub const ON_TERTIARY_CONTAINER_RGB: Rgb = Rgb(245, 208, 145); // #F5D091

pub const ERROR_RGB: Rgb = Rgb(242, 184, 181); // #F2B8B5
pub const ERROR_CONTAINER_RGB: Rgb = Rgb(120, 36, 44); // #78242C
pub const ON_ERROR_CONTAINER_RGB: Rgb = Rgb(255, 218, 214); // #FFDAD6

pub const SURFACE_CONTAINER_RGB: Rgb = Rgb(36, 35, 44); // #24232C
pub const ON_SURFACE_RGB: Rgb = Rgb(230, 224, 233); // #E6E0E9
pub const ON_SURFACE_VARIANT_RGB: Rgb = Rgb(147, 143, 153); // #938F99

// Preformatted ANSI constants
pub const PRIMARY: &str = "\x1b[38;2;208;188;255m";
pub const PRIMARY_CONTAINER_BG: &str = "\x1b[48;2;62;52;99m";
pub const ON_PRIMARY_CONTAINER: &str = "\x1b[38;2;234;221;255m";

pub const SECONDARY: &str = "\x1b[38;2;204;194;220m";
pub const ERROR: &str = "\x1b[38;2;242;184;181m";

pub const SURFACE_CONTAINER_BG: &str = "\x1b[48;2;36;35;44m";
pub const SURFACE_CONTAINER_HIGH_BG: &str = "\x1b[48;2;49;48;58m";
pub const ON_SURFACE: &str = "\x1b[38;2;230;224;233m";
pub const ON_SURFACE_VARIANT: &str = "\x1b[38;2;147;143;153m";
pub const OUTLINE: &str = "\x1b[38;2;102;98;112m"; // #666270

// Syntax highlighting tones
pub const SYN_CMD_VALID: &str = "\x1b[38;2;166;227;161m"; // #A6E3A1
pub const SYN_CMD_INVALID: &str = "\x1b[38;2;243;139;168m"; // #F38BA8
pub const SYN_OPERATOR: &str = PRIMARY;
pub const SYN_STRING: &str = "\x1b[38;2;249;226;175m"; // #F9E2AF
pub const SYN_VAR: &str = "\x1b[38;2;137;220;235m"; // #89DCEB
pub const SYN_FLAG: &str = SECONDARY;
pub const SYN_GHOST: &str = "\x1b[38;2;110;106;120m"; // #6E6A78
