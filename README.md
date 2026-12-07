# Selenium Shell

A fast, ergonomic interactive Unix shell written in Rust. Combines POSIX/bash execution semantics with fish-like live UX, zsh-style directory ergonomics, and a Material You 3 terminal UI.

## Features

- **Startup System Fetch**:
  - Runs `fastfetch` automatically on interactive startup when installed, or falls back to a fast built-in Rust fetch with per-distro ASCII logos (and strips ANSI color codes automatically in headless/non-graphical TTYs).
- **Material You 3 Terminal UI**:
  - Two-line tonal pill prompt (` ... `) with path, direct `.git/HEAD` branch reading (including worktrees and detached HEAD), active jobs badge, execution timer (`>= 500ms`), and non-zero exit badge.
  - Interactive rounded Tab-completion grid (`Tab` / `Shift+Tab` / arrows) and `Ctrl+R` fuzzy history search overlay.
  - Live TrueColor syntax highlighting (commands, flags, strings, `$VAR`, operators, existing paths, and auto-cd directories) plus fish-style ghost-text autosuggestions (`Right` / `Ctrl+F`).
- **Fast `$PATH` Cache**:
  - Caches executable lookups (`X_OK` + directory precedence) and invalidates automatically when `PATH` changes.
- **Bash Execution & Job Control**:
  - Multi-stage pipelines (`|`), chains (`&&`, `||`, `;`), redirections (`<`, `<<<`, `>`, `>>`, `2>`, `2>>`, `&>`, `&>>`, `2>&1`, `>&2`).
  - Command substitution `$(...)` with nested parens/quotes, inline env overrides (`FOO=1 cmd`), `alias`/`unalias`, `source`/`.`.
  - Background jobs (`&`), `Ctrl+Z` suspend handling, `jobs`, `fg`, `bg`.
- **Zsh & Fish Ergonomics**:
  - `auto-cd` (type a directory path to enter it), `pushd` / `popd` / `dirs`, recursive globs (`**/*.rs`), tilde (`~`) and parameter (`$VAR`, `${VAR}`, `$?`, `$$`) expansion.
  - Live abbreviations (`abbr gs='git status'`) that expand on `Space` or `Enter`, plus frecency directory jumping (`z <pattern>`).
  - Persistent history and `z` database stored atomically in `$XDG_DATA_HOME/selenium/`.

## Building & Running

Requires Rust (stable, edition 2024) and a Nerd Font for rounded pill glyphs in the prompt.

```bash
cargo build --release
./target/release/selenium
```

Run tests and lints:

```bash
cargo clippy --all-targets -- -D warnings
cargo test
```

## Configuration & First-Time Setup

On the first interactive launch (when `~/.config/selenium/rc` does not exist yet), `selenium` runs an interactive setup wizard (like `zsh-newuser-install` / `p10k configure`):

- Checks whether Nerd Font glyphs render properly and can **download & install JetBrainsMono Nerd Font** to `~/.local/share/fonts` automatically (or switch to a clean Unicode mode if you prefer no extra fonts).
- Configures two-line vs. single-line prompt, `auto-cd`, and starter aliases/abbreviations.
- You can re-run the wizard anytime with `setup`.

Interactive sessions automatically source `~/.config/selenium/rc` (`$XDG_CONFIG_HOME/selenium/rc`):

```sh
export EDITOR=nvim
alias ll='ls -la'
abbr gs='git status'
abbr gc='git commit -m'
```

## Keybindings

| Key | Action |
|---|---|
| `Tab` / `Shift+Tab` | Open / navigate completion menu |
| `Right` / `Ctrl+F` | Move right or accept ghost suggestion at end of line |
| `Ctrl+R` | Fuzzy history search (`Up`/`Down` to select, `Enter` to run, `Tab` to edit) |
| `Up` / `Down` | Navigate history (preserves current draft) |
| `Ctrl+Left` / `Ctrl+Right` | Jump by word |
| `Ctrl+W` / `Ctrl+U` / `Ctrl+K` | Delete word / to start / to end |
| `Ctrl+L` | Clear screen and redraw prompt |
| `Ctrl+C` / `Ctrl+Z` | Interrupt or suspend foreground job without exiting shell |
| `Ctrl+D` | Exit shell on empty line |

## Architecture

- `src/lexer.rs` & `src/parser.rs` — quoting-aware tokenizer (`WordPart`) and pipeline/chain parser
- `src/expand.rs` — tilde, parameter, `$(...)`, and recursive `**` glob expansion
- `src/executor.rs` & `src/jobs.rs` — process groups, fd wiring, signal handling, and job control
- `src/builtins.rs` & `src/config.rs` — `cd`, `z`, `pushd`/`popd`, `export`/`unset`, `alias`, `abbr`, `type`, `source`, `jobs`/`fg`/`bg`
- `src/path_cache.rs` — `$PATH` executable cache
- `src/line_editor.rs`, `src/completer.rs`, `src/highlighter.rs`, `src/prompt.rs`, `src/theme.rs` — raw-mode `termios` editor and Material You 3 renderer
- `src/history.rs` & `src/z_jump.rs` — atomic XDG persistence for history and frecency data
