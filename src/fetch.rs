use std::env;
use std::ffi::CStr;
use std::fs;
use std::process::Command;

use crate::path_cache::PathCache;
use crate::theme::{
    ON_SURFACE, ON_SURFACE_VARIANT, PRIMARY, RESET, SYN_CMD_VALID, SYN_STRING, SYN_VAR,
};

pub fn greeting_enabled() -> bool {
    env::var_os("SELENIUM_GREETING").is_none_or(|v| v != "0")
}

/// Runs `fastfetch` if installed in `$PATH`, otherwise renders the built-in Rust fetch.
pub fn show_startup_fetch(path_cache: &mut PathCache) {
    if !greeting_enabled() {
        return;
    }

    if let Some(bin) = path_cache.resolve("fastfetch") {
        let _ = Command::new(bin).status();
        return;
    }

    print!("{}", render_builtin_fetch());
}

/// True when running in a graphical terminal with color support (not a raw Linux TTY / NO_COLOR).
pub fn has_graphical_color() -> bool {
    if env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    let term = env::var("TERM").unwrap_or_default();
    if term.is_empty() || term == "dumb" || term == "linux" {
        return false;
    }
    env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

pub fn render_builtin_fetch() -> String {
    let color = has_graphical_color();
    let (distro_id, distro_name) = read_os_release();
    let logo = distro_logo(&distro_id);

    let user = env::var("USER").unwrap_or_else(|_| "user".to_string());
    let (host, kernel) = read_uname();
    let uptime = read_uptime();
    let memory = read_memory();

    let mut info: Vec<String> = Vec::with_capacity(8);
    if color {
        info.push(format!("{PRIMARY}{user}{RESET}@{PRIMARY}{host}{RESET}"));
        info.push(format!(
            "{ON_SURFACE_VARIANT}os     {RESET}{ON_SURFACE}{distro_name}{RESET}"
        ));
        info.push(format!(
            "{ON_SURFACE_VARIANT}kernel {RESET}{ON_SURFACE}{kernel}{RESET}"
        ));
        info.push(format!(
            "{ON_SURFACE_VARIANT}uptime {RESET}{ON_SURFACE}{uptime}{RESET}"
        ));
        info.push(format!(
            "{ON_SURFACE_VARIANT}memory {RESET}{ON_SURFACE}{memory}{RESET}"
        ));
        info.push(format!(
            "{ON_SURFACE_VARIANT}shell  {RESET}{ON_SURFACE}selenium {}{RESET}",
            env!("CARGO_PKG_VERSION")
        ));
        info.push(format!(
            "{PRIMARY}● {SYN_CMD_VALID}● {SYN_STRING}● {SYN_VAR}● {ON_SURFACE}●{RESET}"
        ));
    } else {
        info.push(format!("{user}@{host}"));
        info.push(format!("os     {distro_name}"));
        info.push(format!("kernel {kernel}"));
        info.push(format!("uptime {uptime}"));
        info.push(format!("memory {memory}"));
        info.push(format!("shell  selenium {}", env!("CARGO_PKG_VERSION")));
    }

    let rows = logo.len().max(info.len());
    let logo_w = logo.iter().map(|l| l.chars().count()).max().unwrap_or(10);
    let mut out = String::with_capacity(512);

    for i in 0..rows {
        let l = logo.get(i).copied().unwrap_or("");
        let pad = logo_w.saturating_sub(l.chars().count());
        if color {
            out.push_str(PRIMARY);
        }
        out.push_str(l);
        if color {
            out.push_str(RESET);
        }
        for _ in 0..pad + 3 {
            out.push(' ');
        }
        if let Some(line) = info.get(i) {
            out.push_str(line);
        }
        out.push('\n');
    }

    out
}

pub fn distro_logo(distro_id: &str) -> &'static [&'static str] {
    match distro_id {
        "cachyos" => &[
            "   /''''''''/",
            "  /   /''''/ ",
            " /   /       ",
            "/   /    __  ",
            "\\   \\   |__| ",
            " \\   \\_____  ",
            "  \\________\\ ",
        ],
        "arch" | "endeavouros" | "manjaro" => &[
            "      /\\      ",
            "     /  \\     ",
            "    /\\   \\    ",
            "   /      \\   ",
            "  /   ,,   \\  ",
            " /   |  |  -\\ ",
            "/_-''    ''-_\\",
        ],
        "ubuntu" | "pop" | "linuxmint" => &[
            "         _   ",
            "     ---(_)  ",
            " _/  ---  \\  ",
            "(_) |   |    ",
            "  \\  --- _/  ",
            "     ---(_)  ",
            "             ",
        ],
        "debian" => &[
            "   _____   ",
            "  /  __ \\  ",
            " |  /    | ",
            " |  \\___-  ",
            " -_        ",
            "   --_     ",
            "           ",
        ],
        "fedora" => &[
            "    ______   ",
            "   /   ___)  ",
            "  |   |      ",
            "__|   |__    ",
            "(__   ___)   ",
            "  |  |       ",
            "  |__|       ",
        ],
        "nixos" => &[
            "  \\\\  \\\\ //  ",
            " ==\\\\__\\\\/== ",
            "   //   \\\\   ",
            "==//     \\\\==",
            "  //\\\\__//   ",
            " //  \\\\  \\\\  ",
            "             ",
        ],
        "alpine" => &[
            "    /\\ /\\    ",
            "   /  \\  \\   ",
            "  / /\\ \\  \\  ",
            " / /  \\ \\  \\ ",
            "/_/    \\_\\__\\",
            "             ",
        ],
        _ => &[
            "    .--.    ",
            "   |o_o |   ",
            "   |:_/ |   ",
            "  //   \\ \\  ",
            " (|     | ) ",
            "/'\\_   _/`\\ ",
            "\\___)=(___/ ",
        ],
    }
}

fn read_os_release() -> (String, String) {
    let Ok(content) = fs::read_to_string("/etc/os-release") else {
        return ("linux".to_string(), "Linux".to_string());
    };
    let mut id = String::from("linux");
    let mut pretty = String::from("Linux");

    for line in content.lines() {
        if let Some(v) = line.strip_prefix("ID=") {
            id = v.trim_matches('"').to_lowercase();
        } else if let Some(v) = line.strip_prefix("PRETTY_NAME=") {
            pretty = v.trim_matches('"').to_string();
        }
    }
    (id, pretty)
}

fn read_uname() -> (String, String) {
    let mut uts: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut uts) } != 0 {
        return ("localhost".to_string(), "unknown".to_string());
    }
    let host = unsafe { CStr::from_ptr(uts.nodename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let release = unsafe { CStr::from_ptr(uts.release.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (host, release)
}

fn read_uptime() -> String {
    let Ok(content) = fs::read_to_string("/proc/uptime") else {
        return "unknown".to_string();
    };
    let secs = content
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

fn read_memory() -> String {
    let Ok(content) = fs::read_to_string("/proc/meminfo") else {
        return "unknown".to_string();
    };
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = parse_kb(rest);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = parse_kb(rest);
        }
    }
    if total_kb == 0 {
        return "unknown".to_string();
    }
    let used_gib = (total_kb.saturating_sub(avail_kb)) as f64 / (1024.0 * 1024.0);
    let total_gib = total_kb as f64 / (1024.0 * 1024.0);
    format!("{used_gib:.2} GiB / {total_gib:.2} GiB")
}

fn parse_kb(rest: &str) -> u64 {
    rest.split_whitespace()
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_distinct_logos_per_distro() {
        assert_ne!(distro_logo("arch"), distro_logo("ubuntu"));
        assert_ne!(distro_logo("cachyos"), distro_logo("fedora"));
        assert_ne!(distro_logo("nixos"), distro_logo("unknown_distro"));
    }

    #[test]
    fn omits_ansi_codes_when_no_color_or_headless_tty() {
        let prev_term = env::var_os("TERM");
        let prev_nocolor = env::var_os("NO_COLOR");
        unsafe {
            env::set_var("TERM", "linux");
            env::remove_var("NO_COLOR");
        }
        assert!(!has_graphical_color());
        let plain = render_builtin_fetch();
        assert!(
            !plain.contains('\x1b'),
            "plain tty must not contain ANSI: {plain}"
        );

        match prev_term {
            Some(v) => unsafe { env::set_var("TERM", v) },
            None => unsafe { env::remove_var("TERM") },
        }
        match prev_nocolor {
            Some(v) => unsafe { env::set_var("NO_COLOR", v) },
            None => unsafe { env::remove_var("NO_COLOR") },
        }
    }
}
