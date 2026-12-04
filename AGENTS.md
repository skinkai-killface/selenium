# Project: Fast Rust Shell

## Goal
Build a high-performance, responsive, and ergonomic interactive shell in Rust for Linux/Unix-like systems.
Prioritize low startup latency, minimal hot-path allocations, clean error handling, and rock-solid process/signal management.

## Tech Stack & Architecture Principles
- Language: Rust (latest stable edition).
- Keep the core execution engine modular and decoupled from UI/prompt rendering:
  1. `lexer` / `parser`: tokenizes input, handles quotes (`'`, `"`), escapes (`\`), pipes (`|`), redirections (`>`, `>>`, `<`), background execution (`&`), variables (`$VAR`), and globs (`*`, `?`).
  2. `builtins`: internal commands that must run in the shell process (`cd`, `exit`, `export`, `unset`, `alias`, `jobs`, `fg`, `bg`, `history`).
  3. `executor`: spawns external processes, wires file descriptors (`dup2` / `Stdio`), manages process groups (`setpgid`, `tcsetpgrp`), and handles signals (`SIGINT`, `SIGTSTP`, `SIGCHLD`).
  4. `line_editor`: interactive input, history search, completions, and syntax/command hints.
  5. `prompt`: fast, non-blocking prompt rendering (avoid heavy external subprocesses on every prompt draw).

## Performance Rules
- Minimize heap allocations inside the prompt render loop and input keystroke handler.
- Cache `PATH` executable lookups and invalidate cache only when `PATH` changes or on miss (fallback to scan).
- Never block the main prompt on slow operations (like git status in huge repos): use timeouts, lightweight checks, or async/cached state.
- Avoid spawning unnecessary subshells when a builtin or direct exec suffices.

## Cool & Ergonomic Features to Include
- **Live command validity / syntax hint**: highlight valid vs. unknown commands/paths as the user types, plus inline ghost-text autosuggestions from history/completions (accept with `Right` arrow or `Ctrl+F`).
- **Smart fuzzy history search (`Ctrl+R`)**: fast interactive search over command history with timestamps/cwd context if available.
- **Instant directory jump (`z` / smart `cd`)**: track frequently/recently visited directories (frecency) so jumping to a project folder takes a few keystrokes.
- **Command execution timer & exit status badge**: show execution duration if a command takes longer than a threshold (e.g., > 500ms) and clearly indicate non-zero exit codes.
- **Smart context-aware completions**: complete builtins, binaries in `PATH`, files/dirs, git branches/subcommands, or environment variables.
- **Custom hooks & keybindings**: support startup config (`~/.config/<shellname>/config` or `.rs` / `.toml` / shell-like config) for aliases, env vars, and hooks (`precmd`, `preexec`).

## Coding & Safety Standards
- Prefer explicit error types (`thiserror` / `anyhow` or custom enums) over `.unwrap()` / `.expect()` in runtime paths.
- Properly reap zombie child processes and restore terminal foreground process group when a child exits or stops.
- Write unit tests for parser/expansion logic and integration tests for pipelines, redirections, builtins, and exit codes.
- When proposing or implementing changes, briefly explain trade-offs (latency, portability, complexity) and keep diffs focused.