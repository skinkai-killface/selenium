use std::env;
use std::fmt::Write as FmtWrite;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::rc_file_path;
use crate::history::atomic_write;
use crate::line_editor::{NavKey, RawModeGuard, read_nav_key, restore_termios};
use crate::theme::{
    ICON_CLOCK, ICON_DIR, ICON_GIT, ICON_JOBS, ON_PRIMARY_CONTAINER_RGB,
    ON_SECONDARY_CONTAINER_RGB, ON_SURFACE, ON_SURFACE_VARIANT, ON_TERTIARY_CONTAINER_RGB,
    PILL_LEFT, PILL_RIGHT, PRIMARY, PRIMARY_CONTAINER_RGB, RESET, Rgb, SECONDARY_CONTAINER_RGB,
    SURFACE_CONTAINER_RGB, SYN_CMD_VALID, TERTIARY_CONTAINER_RGB,
};

const NERD_FONT_URL: &str =
    "https://github.com/ryanoasis/nerd-fonts/releases/latest/download/JetBrainsMono.tar.xz";

struct CursorHideGuard;
impl Drop for CursorHideGuard {
    fn drop(&mut self) {
        let _ = io::stdout().write_all(b"\x1b[?25h");
        let _ = io::stdout().flush();
    }
}

/// Interactive step-by-step setup wizard (one question per screen, arrow-key buttons).
pub fn run_setup_wizard() -> io::Result<bool> {
    let Some(rc_path) = rc_file_path() else {
        return Ok(false);
    };

    let Some(use_nerd) = step_nerd_font()? else {
        write_minimal_rc(&rc_path)?;
        return Ok(true);
    };

    let Some(layout_idx) = select_screen(
        "Step 2 of 5 · Prompt Layout",
        "Choose how your prompt should look:",
        "",
        &["Two-line pills + ╰─❯", "Compact single-line"],
        0,
    )?
    else {
        write_minimal_rc(&rc_path)?;
        return Ok(true);
    };
    let one_line = layout_idx == 1;

    let Some(autocd) = ask_yes_no_screen(
        "Step 3 of 5 · Auto-cd",
        "Enter a directory just by typing its name (without `cd`)?",
        "",
        true,
    )?
    else {
        write_minimal_rc(&rc_path)?;
        return Ok(true);
    };

    let Some(starter_shortcuts) = ask_yes_no_screen(
        "Step 4 of 5 · Starter Shortcuts",
        "Include starter aliases (`ll`, `la`) and live abbreviations (`gs`, `gc`)?",
        "",
        true,
    )?
    else {
        write_minimal_rc(&rc_path)?;
        return Ok(true);
    };

    let Some(show_greeting) = ask_yes_no_screen(
        "Step 5 of 5 · Startup Fetch",
        "Show system fetch (`fastfetch` or built-in fetch) when opening a terminal?",
        "",
        true,
    )?
    else {
        write_minimal_rc(&rc_path)?;
        return Ok(true);
    };

    let content = build_rc_content(use_nerd, one_line, autocd, starter_shortcuts, show_greeting);
    atomic_write(&rc_path, &content)?;

    let mut out = io::stdout();
    out.write_all(b"\x1b[2J\x1b[H\x1b[?25h")?;
    writeln!(
        out,
        "{SYN_CMD_VALID}✓ Saved configuration to {}{RESET}",
        rc_path.display()
    )?;
    writeln!(
        out,
        "{ON_SURFACE_VARIANT}Run `setup` anytime to reconfigure.{RESET}\n"
    )?;
    out.flush()?;
    Ok(true)
}

fn step_nerd_font() -> io::Result<Option<bool>> {
    loop {
        let preview = render_sample_pills();
        let Some(looks_good) = ask_yes_no_screen(
            "Step 1 of 5 · Font Check",
            "Do you see rounded pill edges and icons cleanly (no `□` or `?`)?",
            &preview,
            true,
        )?
        else {
            return Ok(None);
        };

        if looks_good {
            return Ok(Some(true));
        }

        let Some(choice) = select_screen(
            "Step 1 of 5 · Install Nerd Font",
            "Nerd Font glyphs were not detected. How would you like to proceed?",
            "",
            &[
                "Install JetBrainsMono Nerd Font (~/.local/share/fonts)",
                "Show package manager command",
                "Continue with clean Unicode (no Nerd Font)",
            ],
            0,
        )?
        else {
            return Ok(None);
        };

        match choice {
            0 => {
                // Leave raw mode while `curl` / `tar` / `fc-cache` print progress.
                restore_termios();
                let mut out = io::stdout();
                out.write_all(b"\x1b[2J\x1b[H\x1b[?25h")?;
                out.flush()?;

                if install_jetbrains_nerd_font() {
                    println!(
                        "\n{SYN_CMD_VALID}✓ Installed! Select 'JetBrainsMono Nerd Font' in your terminal settings.{RESET}"
                    );
                    let retry = ask_yes_no_screen(
                        "Step 1 of 4 · Re-check Font",
                        "Re-check Nerd Font icons now?",
                        &render_sample_pills(),
                        true,
                    )?;
                    if retry == Some(true) {
                        continue;
                    }
                    return Ok(Some(false));
                }
                return Ok(Some(false));
            }
            1 => {
                let mut out = io::stdout();
                out.write_all(b"\x1b[2J\x1b[H\x1b[?25h")?;
                print_pkg_manager_hint();
                let _ = ask_yes_no_screen(
                    "Step 1 of 4 · Continue",
                    "Continue with clean Unicode mode for now?",
                    "",
                    true,
                )?;
                return Ok(Some(false));
            }
            _ => return Ok(Some(false)),
        }
    }
}

fn ask_yes_no_screen(
    title: &str,
    question: &str,
    preview: &str,
    default_yes: bool,
) -> io::Result<Option<bool>> {
    let initial = if default_yes { 0 } else { 1 };
    let res = select_screen(title, question, preview, &["✓ Yes", "✗ No"], initial)?;
    Ok(res.map(|idx| idx == 0))
}

fn select_screen(
    title: &str,
    question: &str,
    preview: &str,
    options: &[&str],
    initial: usize,
) -> io::Result<Option<usize>> {
    let _raw = RawModeGuard::enter()?;
    let _cursor = CursorHideGuard;
    let mut out = io::stdout();
    let mut selected = initial.min(options.len().saturating_sub(1));

    loop {
        let mut buf = String::with_capacity(512);
        buf.push_str("\x1b[2J\x1b[H\x1b[?25l\n");
        let _ = writeln!(buf, "  {PRIMARY}{title}{RESET}\r");
        let _ = writeln!(buf, "  {ON_SURFACE}{question}{RESET}\r");
        if !preview.is_empty() {
            let _ = writeln!(buf, "\r\n  {preview}\r");
        }
        buf.push_str("\r\n  ");
        for (i, label) in options.iter().enumerate() {
            if i > 0 {
                buf.push_str("  ");
            }
            if i == selected {
                push_pill_always(
                    &mut buf,
                    PRIMARY_CONTAINER_RGB,
                    ON_PRIMARY_CONTAINER_RGB,
                    label,
                );
            } else {
                push_pill_always(
                    &mut buf,
                    SURFACE_CONTAINER_RGB,
                    ON_SURFACE_VARIANT_RGB,
                    label,
                );
            }
        }
        let _ = writeln!(
            buf,
            "\r\n\r\n  {ON_SURFACE_VARIANT}←/→ or ↑/↓ to choose · Enter to confirm · Esc to skip{RESET}\r"
        );

        out.write_all(buf.as_bytes())?;
        out.flush()?;

        match read_nav_key()? {
            NavKey::Left | NavKey::Up | NavKey::Char('h') | NavKey::Char('k') => {
                selected = if selected == 0 {
                    options.len() - 1
                } else {
                    selected - 1
                };
            }
            NavKey::Right | NavKey::Down | NavKey::Char('l') | NavKey::Char('j') => {
                selected = (selected + 1) % options.len();
            }
            NavKey::Enter => return Ok(Some(selected)),
            NavKey::Esc | NavKey::Char('q') => return Ok(None),
            _ => {}
        }
    }
}

const ON_SURFACE_VARIANT_RGB: Rgb = Rgb(147, 143, 153);

fn push_pill_always(out: &mut String, bg: Rgb, fg: Rgb, content: &str) {
    bg.push_fg(out);
    out.push_str(PILL_LEFT);
    bg.push_bg(out);
    fg.push_fg(out);
    out.push(' ');
    out.push_str(content);
    out.push(' ');
    out.push_str(RESET);
    bg.push_fg(out);
    out.push_str(PILL_RIGHT);
    out.push_str(RESET);
}

fn render_sample_pills() -> String {
    let mut out = String::new();
    let samples = [
        (
            PRIMARY_CONTAINER_RGB,
            ON_PRIMARY_CONTAINER_RGB,
            format!("{ICON_DIR} ~/projects"),
        ),
        (
            SECONDARY_CONTAINER_RGB,
            ON_SECONDARY_CONTAINER_RGB,
            format!("{ICON_GIT} main"),
        ),
        (
            TERTIARY_CONTAINER_RGB,
            ON_TERTIARY_CONTAINER_RGB,
            format!("{ICON_CLOCK} 1.2s"),
        ),
        (
            SECONDARY_CONTAINER_RGB,
            ON_SECONDARY_CONTAINER_RGB,
            format!("{ICON_JOBS} 1"),
        ),
    ];
    for (i, (bg, fg, label)) in samples.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        push_pill_always(&mut out, *bg, *fg, label);
    }
    out
}

fn install_jetbrains_nerd_font() -> bool {
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        eprintln!("  HOME is not set.");
        return false;
    };
    let font_dir = home.join(".local/share/fonts/JetBrainsMonoNerd");
    if let Err(err) = fs::create_dir_all(&font_dir) {
        eprintln!("  failed to create {}: {err}", font_dir.display());
        return false;
    }

    let archive = env::temp_dir().join(format!("JetBrainsMono_{}.tar.xz", std::process::id()));
    println!("  Downloading JetBrainsMono Nerd Font...");
    let dl = Command::new("curl")
        .args(["-fL", "--progress-bar", NERD_FONT_URL, "-o"])
        .arg(&archive)
        .status();

    let Ok(dl_status) = dl else {
        eprintln!("  `curl` not found.");
        return false;
    };
    if !dl_status.success() {
        eprintln!("  download failed (check internet connection).");
        let _ = fs::remove_file(&archive);
        return false;
    }

    println!("  Extracting into {}...", font_dir.display());
    let extract = Command::new("tar")
        .arg("-xJf")
        .arg(&archive)
        .arg("-C")
        .arg(&font_dir)
        .status();
    let _ = fs::remove_file(&archive);

    if !matches!(extract, Ok(s) if s.success()) {
        eprintln!("  failed to extract archive (is `tar` / `xz` installed?).");
        return false;
    }

    println!("  Refreshing font cache (`fc-cache -fv`)...");
    let _ = Command::new("fc-cache").args(["-f", "-v"]).status();
    true
}

fn print_pkg_manager_hint() {
    println!("\n  Install a Nerd Font with your package manager:");
    if has_cmd("pacman") {
        println!("    sudo pacman -S --needed ttf-jetbrains-mono-nerd");
    } else if has_cmd("dnf") {
        println!("    sudo dnf install jetbrains-mono-fonts");
    } else if has_cmd("brew") {
        println!("    brew install --cask font-jetbrains-mono-nerd-font");
    } else {
        println!(
            "    Download from https://www.nerdfonts.com/font-downloads into ~/.local/share/fonts && fc-cache -fv"
        );
    }
    println!();
}

fn has_cmd(name: &str) -> bool {
    env::var_os("PATH")
        .map(|p| env::split_paths(&p).any(|d| d.join(name).is_file()))
        .unwrap_or(false)
}

fn write_minimal_rc(path: &Path) -> io::Result<()> {
    atomic_write(
        path,
        "# Selenium Shell configuration\n# Run `setup` anytime to reconfigure.\n",
    )
}

pub fn build_rc_content(
    nerd_font: bool,
    one_line: bool,
    autocd: bool,
    starter_shortcuts: bool,
    show_greeting: bool,
) -> String {
    let mut rc = String::from("# Selenium Shell configuration (generated by `setup`)\n\n");
    rc.push_str(&format!(
        "export SELENIUM_NERD_FONT={}\n",
        if nerd_font { 1 } else { 0 }
    ));
    rc.push_str(&format!(
        "export SELENIUM_PROMPT_STYLE={}\n",
        if one_line { "one_line" } else { "two_line" }
    ));
    rc.push_str(&format!(
        "export SELENIUM_AUTOCD={}\n",
        if autocd { 1 } else { 0 }
    ));
    rc.push_str(&format!(
        "export SELENIUM_GREETING={}\n",
        if show_greeting { 1 } else { 0 }
    ));

    if starter_shortcuts {
        rc.push_str("\n# Aliases\n");
        rc.push_str("alias ll='ls -la'\n");
        rc.push_str("alias la='ls -A'\n");
        rc.push_str("\n# Fish-style live abbreviations (expand on Space/Enter)\n");
        rc.push_str("abbr gs='git status'\n");
        rc.push_str("abbr gc='git commit -m'\n");
    }

    rc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_expected_rc_content() {
        let rc = build_rc_content(false, true, false, true, true);
        assert!(rc.contains("export SELENIUM_NERD_FONT=0"));
        assert!(rc.contains("export SELENIUM_PROMPT_STYLE=one_line"));
        assert!(rc.contains("export SELENIUM_AUTOCD=0"));
        assert!(rc.contains("export SELENIUM_GREETING=1"));
        assert!(rc.contains("alias ll='ls -la'"));
        assert!(rc.contains("abbr gs='git status'"));
    }
}
