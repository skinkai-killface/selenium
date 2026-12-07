use std::env;
use std::io::{self, BufWriter, ErrorKind};
use std::path::PathBuf;
use std::process;
use std::time::{Duration, Instant};

use selenium::config::{AbbrMap, AliasMap, DirStack, rc_file_path};
use selenium::executor::{
    ExecOutcome, ShellState, TerminalControl, execute_program, reap_finished_children, source_file,
    take_sigint,
};
use selenium::fetch::show_startup_fetch;
use selenium::history::History;
use selenium::jobs::JobTable;
use selenium::line_editor::{
    EditorContext, LineEditor, ReadEvent, restore_termios, terminal_columns,
};
use selenium::parser::parse_line;
use selenium::path_cache::PathCache;
use selenium::prompt::Prompt;
use selenium::wizard::run_setup_wizard;
use selenium::z_jump::ZStore;

struct Runtime {
    term: TerminalControl,
    path_cache: PathCache,
    history: History,
    z_store: ZStore,
    aliases: AliasMap,
    abbrs: AbbrMap,
    dir_stack: DirStack,
    jobs: JobTable,
    last_status: i32,
    last_duration: Option<Duration>,
}

impl Runtime {
    fn run_line(&mut self, line: &str) -> Option<i32> {
        match parse_line(line) {
            Ok(None) => {
                self.last_duration = None;
                None
            }
            Ok(Some(program)) => {
                self.history.push(line);
                let started = Instant::now();
                let mut state = ShellState {
                    term: &self.term,
                    path_cache: &mut self.path_cache,
                    history: &self.history,
                    z_store: &mut self.z_store,
                    aliases: &mut self.aliases,
                    abbrs: &mut self.abbrs,
                    dir_stack: &mut self.dir_stack,
                    jobs: &mut self.jobs,
                };
                let outcome = execute_program(&program, self.last_status, &mut state);
                self.last_duration = Some(started.elapsed());

                match outcome {
                    ExecOutcome::Continue(status) => {
                        self.last_status = status;
                        None
                    }
                    ExecOutcome::Exit(code) => Some(code),
                }
            }
            Err(err) => {
                eprintln!("selenium: {err}");
                self.last_status = err.exit_status();
                self.last_duration = None;
                None
            }
        }
    }

    fn load_rc(&mut self) {
        let Some(rc_path) = rc_file_path() else {
            return;
        };
        if !rc_path.exists() {
            let _ = run_setup_wizard();
        }
        if !rc_path.is_file() {
            return;
        }
        let mut state = ShellState {
            term: &self.term,
            path_cache: &mut self.path_cache,
            history: &self.history,
            z_store: &mut self.z_store,
            aliases: &mut self.aliases,
            abbrs: &mut self.abbrs,
            dir_stack: &mut self.dir_stack,
            jobs: &mut self.jobs,
        };
        match source_file(&rc_path, self.last_status, &mut state) {
            Ok(ExecOutcome::Continue(s)) => self.last_status = s,
            Ok(ExecOutcome::Exit(c)) => process::exit(c),
            Err(err) => eprintln!("selenium: {err}"),
        }
    }
}

/// Reads one line directly from `STDIN_FILENO` without userspace read-ahead buffering.
fn read_line_unbuffered(out: &mut String) -> io::Result<usize> {
    out.clear();
    let mut bytes = Vec::with_capacity(128);
    let mut b = [0u8; 1];

    loop {
        let n = unsafe { libc::read(libc::STDIN_FILENO, b.as_mut_ptr().cast(), 1) };
        if n > 0 {
            bytes.push(b[0]);
            if b[0] == b'\n' {
                break;
            }
        } else if n == 0 {
            break;
        } else {
            let err = io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted && bytes.is_empty() {
                return Err(err);
            }
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
    }

    let len = bytes.len();
    out.push_str(&String::from_utf8_lossy(&bytes));
    Ok(len)
}

fn main() {
    let mut rt = Runtime {
        term: TerminalControl::init(),
        path_cache: PathCache::new(),
        history: History::load_default(),
        z_store: ZStore::load_default(),
        aliases: AliasMap::default(),
        abbrs: AbbrMap::default(),
        dir_stack: DirStack::default(),
        jobs: JobTable::new(),
        last_status: 0,
        last_duration: None,
    };

    if rt.term.is_interactive {
        rt.load_rc();
        show_startup_fetch(&mut rt.path_cache);
        let mut prompt = Prompt::new();
        let mut editor = LineEditor::new();
        let mut stdout_writer = BufWriter::new(io::stdout());

        loop {
            reap_finished_children(&mut rt.jobs, true);
            let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
            let cols = terminal_columns();
            let (header_str, prompt_prefix) = prompt.format_two_line(
                &cwd,
                rt.last_status,
                rt.last_duration,
                rt.jobs.active_count(),
                cols,
            );

            let editor_ctx = EditorContext {
                path_cache: &rt.path_cache,
                aliases: &rt.aliases,
                abbrs: &rt.abbrs,
            };
            match editor.read_line(
                &mut stdout_writer,
                header_str,
                prompt_prefix,
                &mut rt.history,
                &editor_ctx,
            ) {
                Ok(ReadEvent::Eof) => break,
                Ok(ReadEvent::Interrupted) => {
                    rt.last_status = 130;
                    rt.last_duration = None;
                }
                Ok(ReadEvent::Line(input)) => {
                    if let Some(exit_code) = rt.run_line(&input) {
                        restore_termios();
                        process::exit(exit_code);
                    }
                }
                Err(err) => {
                    eprintln!("selenium: input error: {err}");
                    rt.last_status = 1;
                    break;
                }
            }
        }

        restore_termios();
    } else {
        let mut line = String::with_capacity(256);

        loop {
            reap_finished_children(&mut rt.jobs, false);
            match read_line_unbuffered(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let _ = take_sigint();
                    if let Some(exit_code) = rt.run_line(&line) {
                        process::exit(exit_code);
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => {
                    let _ = take_sigint();
                    rt.last_status = 130;
                    rt.last_duration = None;
                }
                Err(err) => {
                    eprintln!("selenium: read error: {err}");
                    rt.last_status = 1;
                    break;
                }
            }
        }
    }

    process::exit(rt.last_status);
}
