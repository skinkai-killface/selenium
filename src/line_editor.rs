use std::fmt::Write as FmtWrite;
use std::io::{self, ErrorKind, Write};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::completer::complete;
use crate::config::{AbbrMap, AliasMap};
use crate::highlighter::highlight_line;
use crate::history::History;
use crate::path_cache::PathCache;
use crate::theme::{
    ON_PRIMARY_CONTAINER, ON_PRIMARY_CONTAINER_RGB, ON_SURFACE, ON_SURFACE_VARIANT, OUTLINE,
    PILL_LEFT, PILL_RIGHT, PRIMARY, PRIMARY_CONTAINER_BG, PRIMARY_CONTAINER_RGB, RESET,
    SURFACE_CONTAINER_BG, SURFACE_CONTAINER_HIGH_BG, SYN_GHOST, icon_search, nerd_font_enabled,
    push_pill,
};

static TERMIOS_SAVED: AtomicBool = AtomicBool::new(false);
static mut SAVED_TERMIOS: libc::termios = unsafe { std::mem::zeroed() };
static HOOKS_INSTALLED: Once = Once::new();
static WINCH_RECEIVED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_sigwinch(_sig: libc::c_int) {
    WINCH_RECEIVED.store(true, Ordering::SeqCst);
}

pub fn terminal_columns() -> usize {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) };
    if rc == 0 && ws.ws_col > 0 {
        ws.ws_col as usize
    } else {
        80
    }
}

fn emit_prompt_sp<W: Write>(writer: &mut W, cols: usize) -> io::Result<()> {
    let mut buf = String::with_capacity(cols + 16);
    buf.push_str("\x1b[7m%\x1b[0m");
    for _ in 1..cols {
        buf.push(' ');
    }
    buf.push_str("\r\x1b[K");
    writer.write_all(buf.as_bytes())
}

/// Restores saved terminal attributes if raw mode was previously entered.
/// Async-signal-safe (`tcsetattr` is POSIX async-signal-safe).
pub fn restore_termios() {
    if TERMIOS_SAVED.load(Ordering::Acquire) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const SAVED_TERMIOS);
        }
    }
}

extern "C" fn handle_fatal_signal(sig: libc::c_int) {
    restore_termios();
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

fn install_termios_safety_hooks() {
    HOOKS_INSTALLED.call_once(|| {
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handle_fatal_signal as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = 0;
            libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
            libc::sigaction(libc::SIGHUP, &sa, std::ptr::null_mut());
            libc::sigaction(libc::SIGQUIT, &sa, std::ptr::null_mut());

            let mut winch_sa: libc::sigaction = std::mem::zeroed();
            winch_sa.sa_sigaction = handle_sigwinch as *const () as usize;
            libc::sigemptyset(&mut winch_sa.sa_mask);
            winch_sa.sa_flags = 0;
            libc::sigaction(libc::SIGWINCH, &winch_sa, std::ptr::null_mut());
        }

        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_termios();
            prev_hook(info);
        }));
    });
}

/// RAII guard that enables POSIX raw mode on `STDIN_FILENO` and unconditionally
/// restores the original `termios` attributes on `Drop`.
pub struct RawModeGuard {
    active: bool,
}

impl RawModeGuard {
    pub fn enter() -> io::Result<Self> {
        let mut orig: libc::termios = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut orig) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        if !TERMIOS_SAVED.load(Ordering::Acquire) {
            unsafe {
                SAVED_TERMIOS = orig;
            }
            TERMIOS_SAVED.store(true, Ordering::Release);
            install_termios_safety_hooks();
        }

        let mut raw = orig;
        raw.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
        raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
        raw.c_cflag |= libc::CS8;
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;

        let rc = unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        Ok(Self { active: true })
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        if self.active {
            restore_termios();
            self.active = false;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Char(char),
}

/// Reads a single navigation key in raw mode (for interactive menus/wizards).
pub fn read_nav_key() -> io::Result<NavKey> {
    loop {
        match read_key()? {
            Key::Up => return Ok(NavKey::Up),
            Key::Down => return Ok(NavKey::Down),
            Key::Left => return Ok(NavKey::Left),
            Key::Right => return Ok(NavKey::Right),
            Key::Enter => return Ok(NavKey::Enter),
            Key::Esc | Key::CtrlC => return Ok(NavKey::Esc),
            Key::Tab => return Ok(NavKey::Right),
            Key::ShiftTab => return Ok(NavKey::Left),
            Key::Char(c) => return Ok(NavKey::Char(c)),
            _ => continue,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadEvent {
    Line(String),
    Interrupted,
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Key {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Tab,
    ShiftTab,
    Esc,
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    Home,
    End,
    CtrlC,
    CtrlD,
    CtrlF,
    CtrlK,
    CtrlL,
    CtrlR,
    CtrlU,
    CtrlW,
    Resize,
    Unknown,
}

/// UTF-8 safe line editing buffer where `cursor` always sits on a valid `char` boundary.
#[derive(Debug, Default)]
pub struct EditBuffer {
    buf: String,
    cursor: usize,
}

impl EditBuffer {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            cursor: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.buf
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn at_end(&self) -> bool {
        self.cursor == self.buf.len()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.cursor = 0;
    }

    pub fn set(&mut self, text: &str) {
        self.buf.clear();
        self.buf.push_str(text);
        self.cursor = self.buf.len();
    }

    pub fn insert_char(&mut self, ch: char) {
        self.buf.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }

    pub fn push_str_at_end(&mut self, s: &str) {
        self.buf.push_str(s);
        self.cursor = self.buf.len();
    }

    pub fn replace_range(&mut self, start: usize, end: usize, replacement: &str) {
        self.buf.replace_range(start..end, replacement);
        self.cursor = start + replacement.len();
    }

    pub fn move_left(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor = prev_char_boundary(&self.buf, self.cursor);
        true
    }

    pub fn move_right(&mut self) -> bool {
        if self.cursor >= self.buf.len() {
            return false;
        }
        self.cursor = next_char_boundary(&self.buf, self.cursor);
        true
    }

    pub fn move_word_left(&mut self) {
        let mut idx = self.cursor;
        while idx > 0 {
            let prev = prev_char_boundary(&self.buf, idx);
            if self.buf[prev..idx].chars().all(char::is_whitespace) {
                idx = prev;
            } else {
                break;
            }
        }
        while idx > 0 {
            let prev = prev_char_boundary(&self.buf, idx);
            if self.buf[prev..idx].chars().all(char::is_whitespace) {
                break;
            }
            idx = prev;
        }
        self.cursor = idx;
    }

    pub fn move_word_right(&mut self) {
        let mut idx = self.cursor;
        let len = self.buf.len();
        while idx < len {
            let next = next_char_boundary(&self.buf, idx);
            if self.buf[idx..next].chars().all(char::is_whitespace) {
                idx = next;
            } else {
                break;
            }
        }
        while idx < len {
            let next = next_char_boundary(&self.buf, idx);
            if self.buf[idx..next].chars().all(char::is_whitespace) {
                break;
            }
            idx = next;
        }
        self.cursor = idx;
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.buf.len();
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let prev = prev_char_boundary(&self.buf, self.cursor);
        self.buf.drain(prev..self.cursor);
        self.cursor = prev;
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.cursor >= self.buf.len() {
            return false;
        }
        let next = next_char_boundary(&self.buf, self.cursor);
        self.buf.drain(self.cursor..next);
        true
    }

    /// `Ctrl+W`: deletes the word before the cursor.
    pub fn delete_word_backward(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let old = self.cursor;
        self.move_word_left();
        let new_pos = self.cursor;
        self.buf.drain(new_pos..old);
        true
    }

    /// `Ctrl+U`: deletes from start of line to cursor.
    pub fn delete_to_start(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.buf.drain(0..self.cursor);
        self.cursor = 0;
        true
    }

    /// `Ctrl+K`: deletes from cursor to end of line.
    pub fn delete_to_end(&mut self) -> bool {
        if self.cursor >= self.buf.len() {
            return false;
        }
        self.buf.truncate(self.cursor);
        true
    }
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.saturating_sub(1);
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx + 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i.min(s.len())
}

/// Computes terminal display width of `s`, ignoring ANSI CSI escape sequences
/// and accounting for combining marks (width 0) and wide/emoji chars (width 2).
pub fn visible_width(s: &str) -> usize {
    let mut width = 0;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }
        width += char_display_width(ch);
    }
    width
}

fn char_display_width(ch: char) -> usize {
    let cp = ch as u32;
    if cp == 0 || cp < 0x20 || (0x7f..0xa0).contains(&cp) {
        return 0;
    }
    if (0x0300..=0x036f).contains(&cp)
        || (0x1ab0..=0x1aff).contains(&cp)
        || (0x1dc0..=0x1dff).contains(&cp)
        || (0x20d0..=0x20ff).contains(&cp)
        || (0xfe00..=0xfe0f).contains(&cp)
        || (0xfe20..=0xfe2f).contains(&cp)
    {
        return 0;
    }
    if (0x1100..=0x115f).contains(&cp)
        || (0x2329..=0x232a).contains(&cp)
        || (0x2e80..=0xa4cf).contains(&cp)
        || (0xac00..=0xd7a3).contains(&cp)
        || (0xf900..=0xfaff).contains(&cp)
        || (0xfe10..=0xfe19).contains(&cp)
        || (0xfe30..=0xfe6f).contains(&cp)
        || (0xff00..=0xff60).contains(&cp)
        || (0xffe0..=0xffe6).contains(&cp)
        || (0x1f300..=0x1faff).contains(&cp)
        || (0x20000..=0x3fffd).contains(&cp)
    {
        return 2;
    }
    1
}

struct TabMenu {
    replace_start: usize,
    candidates: Vec<String>,
    selected: usize,
    notice: Option<String>,
}

/// Read-only shell context needed by `LineEditor` for highlighting, completion, and abbrs.
pub struct EditorContext<'a> {
    pub path_cache: &'a PathCache,
    pub aliases: &'a AliasMap,
    pub abbrs: &'a AbbrMap,
}

/// Interactive line editor with Material 3 rendering, syntax highlighting,
/// ghost-text autosuggestions, interactive Tab completion menu, and `Ctrl+R` search UI.
pub struct LineEditor {
    edit: EditBuffer,
    render_buf: String,
    search_query: String,
    last_cursor_row: usize,
    menu: Option<TabMenu>,
}

impl Default for LineEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl LineEditor {
    pub fn new() -> Self {
        Self {
            edit: EditBuffer::with_capacity(256),
            render_buf: String::with_capacity(1024),
            search_query: String::with_capacity(64),
            last_cursor_row: 0,
            menu: None,
        }
    }

    pub fn read_line<W: Write>(
        &mut self,
        writer: &mut W,
        header_str: &str,
        prompt_prefix: &str,
        history: &mut History,
        ctx: &EditorContext<'_>,
    ) -> io::Result<ReadEvent> {
        let _raw_guard = RawModeGuard::enter()?;
        self.edit.clear();
        self.last_cursor_row = 0;
        self.menu = None;
        history.reset_navigation();

        let cols = terminal_columns();
        emit_prompt_sp(writer, cols)?;
        if !header_str.is_empty() {
            writer.write_all(header_str.as_bytes())?;
            writer.write_all(b"\r\n")?;
        }

        let prompt_cols = visible_width(prompt_prefix);
        self.redraw(writer, prompt_prefix, prompt_cols, history, ctx)?;

        loop {
            let key = read_key()?;

            // Handle active Tab completion menu first.
            if self.menu.is_some() {
                match key {
                    Key::Tab | Key::Down | Key::Right => {
                        if let Some(m) = &mut self.menu
                            && !m.candidates.is_empty()
                        {
                            m.selected = (m.selected + 1) % m.candidates.len();
                        }
                        self.redraw(writer, prompt_prefix, prompt_cols, history, ctx)?;
                        continue;
                    }
                    Key::ShiftTab | Key::Up | Key::Left => {
                        if let Some(m) = &mut self.menu
                            && !m.candidates.is_empty()
                        {
                            m.selected = if m.selected == 0 {
                                m.candidates.len() - 1
                            } else {
                                m.selected - 1
                            };
                        }
                        self.redraw(writer, prompt_prefix, prompt_cols, history, ctx)?;
                        continue;
                    }
                    Key::Enter => {
                        self.accept_menu_selection();
                        self.redraw(writer, prompt_prefix, prompt_cols, history, ctx)?;
                        continue;
                    }
                    Key::Esc => {
                        self.menu = None;
                        self.redraw(writer, prompt_prefix, prompt_cols, history, ctx)?;
                        continue;
                    }
                    _ => {
                        self.menu = None;
                    }
                }
            }

            match key {
                Key::Enter => {
                    self.try_expand_abbr(ctx.abbrs);
                    self.redraw_final(writer, prompt_prefix, ctx)?;
                    writer.write_all(b"\n")?;
                    writer.flush()?;
                    return Ok(ReadEvent::Line(self.edit.as_str().to_string()));
                }
                Key::CtrlC => {
                    self.redraw_final(writer, prompt_prefix, ctx)?;
                    writer.write_all(b"^C\n")?;
                    writer.flush()?;
                    self.edit.clear();
                    history.reset_navigation();
                    return Ok(ReadEvent::Interrupted);
                }
                Key::CtrlD => {
                    if self.edit.is_empty() {
                        writer.write_all(b"\n")?;
                        writer.flush()?;
                        return Ok(ReadEvent::Eof);
                    } else {
                        self.edit.delete();
                    }
                }
                Key::CtrlL => {
                    writer.write_all(b"\x1b[2J\x1b[H")?;
                    if !header_str.is_empty() {
                        writer.write_all(header_str.as_bytes())?;
                        writer.write_all(b"\r\n")?;
                    }
                    self.last_cursor_row = 0;
                }
                Key::Char(' ') => {
                    self.try_expand_abbr(ctx.abbrs);
                    self.edit.insert_char(' ');
                }
                Key::Char(ch) => self.edit.insert_char(ch),
                Key::Backspace => {
                    self.edit.backspace();
                }
                Key::Delete => {
                    self.edit.delete();
                }
                Key::Left => {
                    self.edit.move_left();
                }
                Key::Right | Key::CtrlF => {
                    if self.edit.at_end() {
                        if let Some(suffix) = history.suggest_suffix(self.edit.as_str()) {
                            let accepted = suffix.to_string();
                            self.edit.push_str_at_end(&accepted);
                        }
                    } else {
                        self.edit.move_right();
                    }
                }
                Key::WordLeft => self.edit.move_word_left(),
                Key::WordRight => self.edit.move_word_right(),
                Key::Home => self.edit.move_home(),
                Key::End => self.edit.move_end(),
                Key::CtrlW => {
                    self.edit.delete_word_backward();
                }
                Key::CtrlU => {
                    self.edit.delete_to_start();
                }
                Key::CtrlK => {
                    self.edit.delete_to_end();
                }
                Key::Up => {
                    if let Some(entry) = history.navigate_up(self.edit.as_str()) {
                        let s = entry.to_string();
                        self.edit.set(&s);
                    }
                }
                Key::Down => {
                    if let Some(entry) = history.navigate_down() {
                        let s = entry.to_string();
                        self.edit.set(&s);
                    }
                }
                Key::Tab => self.open_tab_completion(ctx.path_cache, ctx.aliases, ctx.abbrs),
                Key::CtrlR => {
                    if let Some(submitted) =
                        self.handle_reverse_search(writer, prompt_prefix, prompt_cols, history)?
                    {
                        self.edit.set(&submitted);
                        self.redraw_final(writer, prompt_prefix, ctx)?;
                        writer.write_all(b"\n")?;
                        writer.flush()?;
                        return Ok(ReadEvent::Line(submitted));
                    }
                }
                Key::ShiftTab | Key::Esc | Key::Resize | Key::Unknown => {}
            }

            self.redraw(writer, prompt_prefix, prompt_cols, history, ctx)?;
        }
    }

    fn accept_menu_selection(&mut self) {
        let Some(menu) = self.menu.take() else {
            return;
        };
        let Some(chosen) = menu.candidates.get(menu.selected) else {
            return;
        };
        let mut insert = chosen.clone();
        if !insert.ends_with('/') {
            insert.push(' ');
        }
        self.edit
            .replace_range(menu.replace_start, self.edit.cursor(), &insert);
    }

    fn try_expand_abbr(&mut self, abbrs: &AbbrMap) {
        let cursor = self.edit.cursor();
        let before = &self.edit.as_str()[..cursor];
        let token_start = before
            .rfind(|c: char| c.is_whitespace() || matches!(c, '|' | '&' | ';'))
            .map_or(0, |i| {
                i + before[i..].chars().next().map_or(1, char::len_utf8)
            });
        let token = &before[token_start..];
        let prefix = before[..token_start].trim_end();
        let is_cmd_pos = prefix.is_empty()
            || prefix.ends_with('|')
            || prefix.ends_with("&&")
            || prefix.ends_with("||")
            || prefix.ends_with(';');
        if is_cmd_pos
            && !token.is_empty()
            && let Some(expansion) = abbrs.get(token)
        {
            self.edit.replace_range(token_start, cursor, expansion);
        }
    }

    fn open_tab_completion(&mut self, path_cache: &PathCache, aliases: &AliasMap, abbrs: &AbbrMap) {
        let Some(comp) = complete(
            self.edit.as_str(),
            self.edit.cursor(),
            path_cache,
            aliases,
            abbrs,
        ) else {
            return;
        };

        let cur_token = &self.edit.as_str()[comp.replace_start..self.edit.cursor()];
        if comp.candidates.len() == 1 {
            let mut single = comp.candidates[0].clone();
            if !single.ends_with('/') {
                single.push(' ');
            }
            self.edit
                .replace_range(comp.replace_start, self.edit.cursor(), &single);
            return;
        }

        if comp.common_prefix.len() > cur_token.len() {
            self.edit
                .replace_range(comp.replace_start, self.edit.cursor(), &comp.common_prefix);
            return;
        }

        const MAX_MENU_ITEMS: usize = 60;
        if comp.candidates.len() > MAX_MENU_ITEMS {
            self.menu = Some(TabMenu {
                replace_start: comp.replace_start,
                candidates: Vec::new(),
                selected: 0,
                notice: Some(format!(
                    "too many matches ({}), type more...",
                    comp.candidates.len()
                )),
            });
        } else {
            self.menu = Some(TabMenu {
                replace_start: comp.replace_start,
                candidates: comp.candidates,
                selected: 0,
                notice: None,
            });
        }
    }

    /// Compact Material 3 `Ctrl+R` reverse-search UI with top 6 matches and highlighted query.
    fn handle_reverse_search<W: Write>(
        &mut self,
        writer: &mut W,
        prompt_prefix: &str,
        prompt_cols: usize,
        history: &History,
    ) -> io::Result<Option<String>> {
        let saved_line = self.edit.as_str().to_string();
        self.search_query.clear();
        let mut match_idx: usize = 0;

        loop {
            let matches = history.fuzzy_search(&self.search_query);
            let shown_count = matches.len().min(6);
            if match_idx >= shown_count && shown_count > 0 {
                match_idx = 0;
            }
            let current_match = matches.get(match_idx).copied().unwrap_or("");

            let cols = terminal_columns().max(1);
            self.render_buf.clear();
            if self.last_cursor_row > 0 {
                let _ = write!(self.render_buf, "\x1b[{}A", self.last_cursor_row);
            }
            self.render_buf.push_str("\r\x1b[J");

            self.render_buf.push_str(prompt_prefix);
            let search_label = format!("{} Search", icon_search());
            push_pill(
                &mut self.render_buf,
                PRIMARY_CONTAINER_RGB,
                ON_PRIMARY_CONTAINER_RGB,
                &search_label,
            );
            let _ = write!(self.render_buf, " {ON_SURFACE}{}{RESET}", self.search_query);

            // Lines 2..: rounded card with up to 6 matching history items
            let card_w = cols.saturating_sub(2).clamp(24, 78);
            let inner_w = card_w.saturating_sub(2);
            self.render_buf.push_str("\r\n");
            self.render_buf.push_str(OUTLINE);
            self.render_buf.push('╭');
            for _ in 0..inner_w {
                self.render_buf.push('─');
            }
            self.render_buf.push('╮');
            self.render_buf.push_str(RESET);

            for (i, item) in matches.iter().take(6).enumerate() {
                self.render_buf.push_str("\r\n");
                let max_text_w = inner_w.saturating_sub(4);
                let truncated = truncate_display(item, max_text_w);
                let pad = inner_w.saturating_sub(visible_width(truncated) + 4);

                self.render_buf.push_str(OUTLINE);
                self.render_buf.push('│');
                if i == match_idx {
                    let _ = write!(
                        self.render_buf,
                        "{PRIMARY_CONTAINER_BG}{ON_PRIMARY_CONTAINER} ❯ "
                    );
                    write_query_highlighted(
                        &mut self.render_buf,
                        truncated,
                        &self.search_query,
                        ON_PRIMARY_CONTAINER,
                    );
                    for _ in 0..=pad {
                        self.render_buf.push(' ');
                    }
                    self.render_buf.push_str(RESET);
                } else {
                    let _ = write!(
                        self.render_buf,
                        "{SURFACE_CONTAINER_BG}{ON_SURFACE_VARIANT}   "
                    );
                    write_query_highlighted(
                        &mut self.render_buf,
                        truncated,
                        &self.search_query,
                        ON_SURFACE_VARIANT,
                    );
                    for _ in 0..=pad {
                        self.render_buf.push(' ');
                    }
                    self.render_buf.push_str(RESET);
                }
                self.render_buf.push_str(OUTLINE);
                self.render_buf.push('│');
                self.render_buf.push_str(RESET);
            }

            if matches.is_empty() {
                let msg = "no matching commands";
                let pad = inner_w.saturating_sub(msg.len() + 4);
                self.render_buf.push_str("\r\n");
                self.render_buf.push_str(OUTLINE);
                self.render_buf.push('│');
                let _ = write!(
                    self.render_buf,
                    "{SURFACE_CONTAINER_BG}{ON_SURFACE_VARIANT}   {msg}"
                );
                for _ in 0..=pad {
                    self.render_buf.push(' ');
                }
                self.render_buf.push_str(RESET);
                self.render_buf.push_str(OUTLINE);
                self.render_buf.push('│');
                self.render_buf.push_str(RESET);
            }

            self.render_buf.push_str("\r\n");
            self.render_buf.push_str(OUTLINE);
            self.render_buf.push('╰');
            for _ in 0..inner_w {
                self.render_buf.push('─');
            }
            self.render_buf.push('╯');
            self.render_buf.push_str(RESET);

            let item_rows = if matches.is_empty() { 1 } else { shown_count };
            let list_rows = item_rows + 2; // top + bottom rounded borders
            let _ = write!(self.render_buf, "\x1b[{list_rows}A");
            let col = prompt_cols
                + if nerd_font_enabled() { 13 } else { 11 }
                + visible_width(&self.search_query)
                + 1;
            let _ = write!(self.render_buf, "\x1b[{col}G\x1b[?25h");
            self.last_cursor_row = 0;

            writer.write_all(self.render_buf.as_bytes())?;
            writer.flush()?;

            match read_key()? {
                Key::Enter => {
                    let chosen = if current_match.is_empty() {
                        saved_line
                    } else {
                        current_match.to_string()
                    };
                    return Ok(Some(chosen));
                }
                Key::CtrlC => {
                    self.edit.set(&saved_line);
                    return Ok(None);
                }
                Key::Esc | Key::Right | Key::Left | Key::Tab => {
                    if !current_match.is_empty() {
                        self.edit.set(current_match);
                    }
                    return Ok(None);
                }
                Key::CtrlR | Key::Down => {
                    if shown_count > 0 {
                        match_idx = (match_idx + 1) % shown_count;
                    }
                }
                Key::Up => {
                    if shown_count > 0 {
                        match_idx = if match_idx == 0 {
                            shown_count - 1
                        } else {
                            match_idx - 1
                        };
                    }
                }
                Key::Backspace => {
                    self.search_query.pop();
                    match_idx = 0;
                }
                Key::Char(ch) => {
                    self.search_query.push(ch);
                    match_idx = 0;
                }
                _ => {}
            }
        }
    }

    fn redraw<W: Write>(
        &mut self,
        writer: &mut W,
        prompt_prefix: &str,
        prompt_cols: usize,
        history: &History,
        ctx: &EditorContext<'_>,
    ) -> io::Result<()> {
        let cols = terminal_columns().max(1);
        self.render_buf.clear();

        if self.last_cursor_row > 0 {
            let _ = write!(self.render_buf, "\x1b[{}A", self.last_cursor_row);
        }
        self.render_buf.push_str("\r\x1b[J");
        self.render_buf.push_str(prompt_prefix);

        highlight_line(
            &mut self.render_buf,
            self.edit.as_str(),
            ctx.path_cache,
            ctx.aliases,
            ctx.abbrs,
        );

        let mut ghost_cols = 0;
        if self.menu.is_none()
            && self.edit.at_end()
            && let Some(suffix) = history.suggest_suffix(self.edit.as_str())
        {
            ghost_cols = visible_width(suffix);
            self.render_buf.push_str(SYN_GHOST);
            self.render_buf.push_str(suffix);
            self.render_buf.push_str(RESET);
        }

        let total_cols = prompt_cols + visible_width(self.edit.as_str()) + ghost_cols;
        if total_cols > 0 && total_cols.is_multiple_of(cols) {
            self.render_buf.push_str("\r\n");
        }
        let mut end_row = total_cols / cols;

        // Render interactive Material 3 Tab menu below the input line if active.
        if let Some(ref menu) = self.menu {
            let menu_rows = render_tab_menu(&mut self.render_buf, menu, cols);
            end_row += menu_rows;
        }

        let cursor_total = prompt_cols + visible_width(&self.edit.as_str()[..self.edit.cursor()]);
        let cursor_row = cursor_total / cols;
        let cursor_col = (cursor_total % cols) + 1;

        let move_up = end_row.saturating_sub(cursor_row);
        if move_up > 0 {
            let _ = write!(self.render_buf, "\x1b[{move_up}A");
        }
        let _ = write!(self.render_buf, "\x1b[{cursor_col}G\x1b[?25h");
        self.last_cursor_row = cursor_row;

        writer.write_all(self.render_buf.as_bytes())?;
        writer.flush()
    }

    fn redraw_final<W: Write>(
        &mut self,
        writer: &mut W,
        prompt_prefix: &str,
        ctx: &EditorContext<'_>,
    ) -> io::Result<()> {
        self.menu = None;
        self.render_buf.clear();
        if self.last_cursor_row > 0 {
            let _ = write!(self.render_buf, "\x1b[{}A", self.last_cursor_row);
        }
        self.render_buf.push_str("\r\x1b[J");
        self.render_buf.push_str(prompt_prefix);
        highlight_line(
            &mut self.render_buf,
            self.edit.as_str(),
            ctx.path_cache,
            ctx.aliases,
            ctx.abbrs,
        );
        self.last_cursor_row = 0;
        writer.write_all(self.render_buf.as_bytes())
    }
}

fn render_tab_menu(out: &mut String, menu: &TabMenu, cols: usize) -> usize {
    if let Some(ref msg) = menu.notice {
        out.push_str("\r\n");
        let _ = write!(
            out,
            "{OUTLINE}╭─ {RESET}{SURFACE_CONTAINER_HIGH_BG}{ON_SURFACE_VARIANT} {msg} {RESET}{OUTLINE} ─╮{RESET}"
        );
        return 1;
    }

    if menu.candidates.is_empty() {
        return 0;
    }

    let max_item_w = menu
        .candidates
        .iter()
        .map(|s| visible_width(s))
        .max()
        .unwrap_or(8)
        .clamp(8, 34);
    let cell_w = max_item_w + 4;
    let max_inner = cols.saturating_sub(4).max(cell_w);
    let num_cols = (max_inner / cell_w).max(1);
    let num_rows = menu.candidates.len().div_ceil(num_cols);
    let inner_w = (num_cols * cell_w).min(max_inner);

    // Top rounded border
    out.push_str("\r\n");
    out.push_str(OUTLINE);
    out.push('╭');
    for _ in 0..inner_w {
        out.push('─');
    }
    out.push('╮');
    out.push_str(RESET);

    for row in 0..num_rows {
        out.push_str("\r\n");
        out.push_str(OUTLINE);
        out.push('│');
        out.push_str(RESET);

        let mut used = 0;
        for col in 0..num_cols {
            let idx = row * num_cols + col;
            let Some(item) = menu.candidates.get(idx) else {
                break;
            };
            let display = truncate_display(item, max_item_w);
            let disp_w = visible_width(display);
            let trail = cell_w.saturating_sub(disp_w + 3);

            if idx == menu.selected {
                if nerd_font_enabled() {
                    PRIMARY_CONTAINER_RGB.push_fg(out);
                    out.push_str(PILL_LEFT);
                    let _ = write!(
                        out,
                        "{PRIMARY_CONTAINER_BG}{ON_PRIMARY_CONTAINER} {display}"
                    );
                    out.push_str(RESET);
                    PRIMARY_CONTAINER_RGB.push_fg(out);
                    out.push_str(PILL_RIGHT);
                    out.push_str(RESET);
                } else {
                    let _ = write!(
                        out,
                        "{PRIMARY_CONTAINER_BG}{ON_PRIMARY_CONTAINER} {display} {RESET}"
                    );
                }
                for _ in 0..trail {
                    out.push(' ');
                }
            } else {
                let _ = write!(out, "{SURFACE_CONTAINER_BG}{ON_SURFACE}  {display}");
                for _ in 0..=trail {
                    out.push(' ');
                }
                out.push_str(RESET);
            }
            used += cell_w;
        }

        if inner_w > used {
            out.push_str(SURFACE_CONTAINER_BG);
            for _ in 0..(inner_w - used) {
                out.push(' ');
            }
            out.push_str(RESET);
        }

        out.push_str(OUTLINE);
        out.push('│');
        out.push_str(RESET);
    }

    // Bottom rounded border
    out.push_str("\r\n");
    out.push_str(OUTLINE);
    out.push('╰');
    for _ in 0..inner_w {
        out.push('─');
    }
    out.push('╯');
    out.push_str(RESET);

    num_rows + 2
}

fn write_query_highlighted(out: &mut String, text: &str, query: &str, base_fg: &str) {
    if query.is_empty() {
        out.push_str(text);
        return;
    }
    let query_lower = query.to_lowercase();
    let text_lower = text.to_lowercase();
    if let Some(pos) = text_lower.find(&query_lower)
        && text.is_char_boundary(pos)
        && text.is_char_boundary(pos + query_lower.len())
    {
        out.push_str(&text[..pos]);
        out.push_str(PRIMARY);
        out.push_str(&text[pos..pos + query_lower.len()]);
        out.push_str(base_fg);
        out.push_str(&text[pos + query_lower.len()..]);
        return;
    }
    out.push_str(text);
}

fn truncate_display(s: &str, max_cols: usize) -> &str {
    let mut cols = 0;
    for (idx, ch) in s.char_indices() {
        let w = char_display_width(ch);
        if cols + w > max_cols {
            return &s[..idx];
        }
        cols += w;
    }
    s
}

enum ReadByte {
    Byte(u8),
    Eof,
    Winch,
}

fn read_byte_or_winch() -> io::Result<ReadByte> {
    let mut b = [0u8; 1];
    loop {
        let n = unsafe { libc::read(libc::STDIN_FILENO, b.as_mut_ptr().cast(), 1) };
        if n > 0 {
            return Ok(ReadByte::Byte(b[0]));
        }
        if n == 0 {
            return Ok(ReadByte::Eof);
        }
        let err = io::Error::last_os_error();
        if err.kind() == ErrorKind::Interrupted {
            if WINCH_RECEIVED.swap(false, Ordering::SeqCst) {
                return Ok(ReadByte::Winch);
            }
            continue;
        }
        return Err(err);
    }
}

fn read_byte() -> io::Result<Option<u8>> {
    loop {
        match read_byte_or_winch()? {
            ReadByte::Byte(b) => return Ok(Some(b)),
            ReadByte::Eof => return Ok(None),
            ReadByte::Winch => continue,
        }
    }
}

fn poll_stdin(timeout_ms: libc::c_int) -> bool {
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    rc > 0 && (pfd.revents & libc::POLLIN) != 0
}

fn read_key() -> io::Result<Key> {
    let first = match read_byte_or_winch()? {
        ReadByte::Byte(b) => b,
        ReadByte::Eof => return Ok(Key::CtrlD),
        ReadByte::Winch => return Ok(Key::Resize),
    };

    match first {
        b'\r' | b'\n' => Ok(Key::Enter),
        0x7f | 0x08 => Ok(Key::Backspace),
        b'\t' => Ok(Key::Tab),
        0x01 => Ok(Key::Home),
        0x03 => Ok(Key::CtrlC),
        0x04 => Ok(Key::CtrlD),
        0x05 => Ok(Key::End),
        0x06 => Ok(Key::CtrlF),
        0x0b => Ok(Key::CtrlK),
        0x0c => Ok(Key::CtrlL),
        0x12 => Ok(Key::CtrlR),
        0x15 => Ok(Key::CtrlU),
        0x17 => Ok(Key::CtrlW),
        0x1b => read_escape_sequence(),
        b if b < 0x20 => Ok(Key::Unknown),
        b if b < 0x80 => Ok(Key::Char(b as char)),
        lead => read_utf8_char(lead),
    }
}

fn read_escape_sequence() -> io::Result<Key> {
    if !poll_stdin(30) {
        return Ok(Key::Esc);
    }
    let Some(second) = read_byte()? else {
        return Ok(Key::Esc);
    };

    match second {
        b'[' => {
            let mut seq = [0u8; 16];
            let mut len = 0;
            while len < seq.len() && poll_stdin(30) {
                let Some(b) = read_byte()? else {
                    break;
                };
                seq[len] = b;
                len += 1;
                if (0x40..=0x7e).contains(&b) {
                    break;
                }
            }
            Ok(match &seq[..len] {
                b"A" => Key::Up,
                b"B" => Key::Down,
                b"C" => Key::Right,
                b"D" => Key::Left,
                b"Z" => Key::ShiftTab,
                b"1;5C" => Key::WordRight,
                b"1;5D" => Key::WordLeft,
                b"H" | b"1~" | b"7~" => Key::Home,
                b"F" | b"4~" | b"8~" => Key::End,
                b"3~" => Key::Delete,
                _ => Key::Unknown,
            })
        }
        b'O' => {
            if !poll_stdin(30) {
                return Ok(Key::Esc);
            }
            let Some(third) = read_byte()? else {
                return Ok(Key::Esc);
            };
            Ok(match third {
                b'A' => Key::Up,
                b'B' => Key::Down,
                b'C' => Key::Right,
                b'D' => Key::Left,
                b'H' => Key::Home,
                b'F' => Key::End,
                _ => Key::Unknown,
            })
        }
        _ => Ok(Key::Esc),
    }
}

fn read_utf8_char(lead: u8) -> io::Result<Key> {
    let expected_len = if lead & 0xe0 == 0xc0 {
        2
    } else if lead & 0xf0 == 0xe0 {
        3
    } else if lead & 0xf8 == 0xf0 {
        4
    } else {
        return Ok(Key::Unknown);
    };

    let mut bytes = [0u8; 4];
    bytes[0] = lead;
    for slot in &mut bytes[1..expected_len] {
        let Some(b) = read_byte()? else {
            return Ok(Key::Unknown);
        };
        *slot = b;
    }

    match std::str::from_utf8(&bytes[..expected_len]) {
        Ok(s) => Ok(s.chars().next().map_or(Key::Unknown, Key::Char)),
        Err(_) => Ok(Key::Unknown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{SYN_CMD_INVALID, SYN_CMD_VALID};

    #[test]
    fn utf8_edit_buffer_moves_and_deletes_on_char_boundaries() {
        let mut eb = EditBuffer::with_capacity(32);
        for ch in "привет 🌍".chars() {
            eb.insert_char(ch);
        }
        assert_eq!(eb.as_str(), "привет 🌍");

        eb.move_left();
        eb.delete();
        assert_eq!(eb.as_str(), "привет ");

        eb.backspace();
        assert_eq!(eb.as_str(), "привет");

        eb.move_left();
        eb.move_left();
        eb.insert_char('!');
        assert_eq!(eb.as_str(), "прив!ет");

        eb.move_end();
        eb.delete_word_backward();
        assert_eq!(eb.as_str(), "");
    }

    #[test]
    fn visible_width_ignores_ansi_and_handles_cyrillic_and_emoji() {
        let colored = "\x1b[38;2;208;188;255m~/папка\x1b[0m 🚀";
        assert_eq!(visible_width(colored), 10);
    }

    #[test]
    fn highlights_valid_builtins_and_unknown_commands() {
        let cache = PathCache::default();
        let aliases = AliasMap::default();
        let abbrs = AbbrMap::default();
        let mut out = String::new();
        highlight_line(
            &mut out,
            "cd /tmp | nonexistent_xyz",
            &cache,
            &aliases,
            &abbrs,
        );
        assert!(out.contains(&format!("{SYN_CMD_VALID}cd{RESET}")));
        assert!(out.contains(&format!("{SYN_CMD_INVALID}nonexistent_xyz{RESET}")));
    }
}
