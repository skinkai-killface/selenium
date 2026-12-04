use std::collections::HashSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crate::builtins::{BuiltinEnv, BuiltinResult, change_directory, is_builtin, run_builtin};
use crate::config::{AbbrMap, AliasMap, DirStack, rc_file_path};
use crate::error::ShellError;
use crate::expand::{expand_single_with, expand_word_with};
use crate::history::History;
use crate::jobs::{JobStatus, JobTable};
use crate::lexer::{Token, Word, tokenize};
use crate::parser::{ChainOp, CommandSpec, Pipeline, Program, RedirectKind, parse_line};
use crate::path_cache::{PathCache, is_executable_file};
use crate::theme::autocd_enabled;
use crate::wizard::run_setup_wizard;
use crate::z_jump::ZStore;

static SIGINT_RECEIVED: AtomicBool = AtomicBool::new(false);
static ACTIVE_CHILD_PGID: AtomicI32 = AtomicI32::new(0);

extern "C" fn handle_sigint(_sig: libc::c_int) {
    SIGINT_RECEIVED.store(true, Ordering::SeqCst);
    let pgid = ACTIVE_CHILD_PGID.load(Ordering::SeqCst);
    if pgid > 0 {
        unsafe {
            libc::kill(-pgid, libc::SIGINT);
        }
    }
}

pub fn take_sigint() -> bool {
    SIGINT_RECEIVED.swap(false, Ordering::SeqCst)
}

const CHILD_DEFAULT_SIGNALS: [libc::c_int; 8] = [
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTSTP,
    libc::SIGTTIN,
    libc::SIGTTOU,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGPIPE,
];

#[derive(Debug, Clone, Copy)]
pub struct TerminalControl {
    pub is_interactive: bool,
    pub shell_pgid: libc::pid_t,
}

impl TerminalControl {
    pub fn init() -> Self {
        let is_interactive = unsafe { libc::isatty(libc::STDIN_FILENO) == 1 };

        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handle_sigint as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = 0;
            libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());

            if is_interactive {
                libc::signal(libc::SIGQUIT, libc::SIG_IGN);
                libc::signal(libc::SIGTSTP, libc::SIG_IGN);
                libc::signal(libc::SIGTTIN, libc::SIG_IGN);
                libc::signal(libc::SIGTTOU, libc::SIG_IGN);

                let pid = libc::getpid();
                let _ = libc::setpgid(pid, pid);
                let shell_pgid = libc::getpgrp();
                let _ = libc::tcsetpgrp(libc::STDIN_FILENO, shell_pgid);

                return Self {
                    is_interactive: true,
                    shell_pgid,
                };
            }
        }

        let shell_pgid = unsafe { libc::getpgrp() };
        Self {
            is_interactive: false,
            shell_pgid,
        }
    }

    fn give_terminal_to(&self, pgid: libc::pid_t) {
        if self.is_interactive && pgid > 0 {
            unsafe {
                let _ = libc::tcsetpgrp(libc::STDIN_FILENO, pgid);
            }
        }
    }

    fn reclaim_terminal(&self) {
        if self.is_interactive && self.shell_pgid > 0 {
            unsafe {
                let _ = libc::tcsetpgrp(libc::STDIN_FILENO, self.shell_pgid);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecOutcome {
    Continue(i32),
    Exit(i32),
}

pub struct ShellState<'a> {
    pub term: &'a TerminalControl,
    pub path_cache: &'a mut PathCache,
    pub history: &'a History,
    pub z_store: &'a mut ZStore,
    pub aliases: &'a mut AliasMap,
    pub abbrs: &'a mut AbbrMap,
    pub dir_stack: &'a mut DirStack,
    pub jobs: &'a mut JobTable,
}

/// Reaps finished background/stopped jobs and prints completion notices in interactive mode.
pub fn reap_finished_children(jobs: &mut JobTable, interactive: bool) {
    let notices = jobs.reap_nonblocking();
    if interactive {
        for note in notices {
            eprintln!("{note}");
        }
    }
    JobTable::reap_stray();
}

/// Executes a startup/sourced script file line by line in the current shell state.
pub fn source_file(
    path: &Path,
    last_status: i32,
    state: &mut ShellState<'_>,
) -> Result<ExecOutcome, ShellError> {
    let content = fs::read_to_string(path).map_err(|source| ShellError::Redirect {
        path: path.display().to_string(),
        source,
    })?;
    let mut status = last_status;
    for line in content.lines() {
        match parse_line(line)? {
            None => continue,
            Some(program) => match execute_program(&program, status, state) {
                ExecOutcome::Continue(c) => status = c,
                ExecOutcome::Exit(c) => return Ok(ExecOutcome::Exit(c)),
            },
        }
    }
    Ok(ExecOutcome::Continue(status))
}

/// Executes a parsed `Program` (one or more pipelines chained by `&&`, `||`, `;`, `&`).
pub fn execute_program(
    program: &Program,
    last_status: i32,
    state: &mut ShellState<'_>,
) -> ExecOutcome {
    let mut status = last_status;

    for item in &program.items {
        let should_run = match item.op {
            None | Some(ChainOp::Seq) => true,
            Some(ChainOp::And) => status == 0,
            Some(ChainOp::Or) => status != 0,
        };
        if !should_run {
            continue;
        }

        match execute_pipeline(&item.pipeline, status, item.background, state) {
            Ok(ExecOutcome::Continue(code)) => status = code,
            Ok(ExecOutcome::Exit(code)) => return ExecOutcome::Exit(code),
            Err(err) => {
                eprintln!("selenium: {err}");
                status = err.exit_status();
            }
        }
    }

    ExecOutcome::Continue(status)
}

struct ExpandedCommand {
    env_overrides: Vec<(String, String)>,
    args: Vec<String>,
    redirects: Vec<(RedirectKind, Option<String>)>,
}

/// Evaluates `$(script)` by forking a subshell with stdout piped back to the parent.
fn eval_command_sub(
    script: &str,
    last_status: i32,
    state: &mut ShellState<'_>,
) -> Result<String, ShellError> {
    let Ok(Some(program)) = parse_line(script) else {
        return Ok(String::new());
    };

    let (reader, writer) = io::pipe()?;
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();

    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error().into());
    }

    if pid == 0 {
        unsafe {
            for sig in CHILD_DEFAULT_SIGNALS {
                libc::signal(sig, libc::SIG_DFL);
            }
            libc::dup2(writer.as_raw_fd(), libc::STDOUT_FILENO);
        }
        drop(reader);
        drop(writer);

        let sub_term = TerminalControl {
            is_interactive: false,
            shell_pgid: state.term.shell_pgid,
        };
        let mut sub_cache = PathCache::new();
        let mut sub_z = ZStore::in_memory();
        let mut sub_jobs = JobTable::new();
        let mut sub_aliases = state.aliases.clone();
        let mut sub_abbrs = state.abbrs.clone();
        let mut sub_stack = DirStack::default();
        let mut sub_state = ShellState {
            term: &sub_term,
            path_cache: &mut sub_cache,
            history: state.history,
            z_store: &mut sub_z,
            aliases: &mut sub_aliases,
            abbrs: &mut sub_abbrs,
            dir_stack: &mut sub_stack,
            jobs: &mut sub_jobs,
        };

        let code = match execute_program(&program, last_status, &mut sub_state) {
            ExecOutcome::Continue(c) | ExecOutcome::Exit(c) => c,
        };
        let _ = io::stdout().flush();
        unsafe { libc::_exit(code) };
    }

    drop(writer);
    let mut output = String::new();
    let mut file = File::from(OwnedFd::from(reader));
    let _ = file.read_to_string(&mut output);

    let mut raw = 0;
    loop {
        let rc = unsafe { libc::waitpid(pid, &mut raw, 0) };
        if rc == -1 && io::Error::last_os_error().kind() == ErrorKind::Interrupted {
            continue;
        }
        break;
    }

    while output.ends_with('\n') {
        output.pop();
    }
    Ok(output)
}

fn expand_alias_prefix(args: &[Word], aliases: &AliasMap) -> Vec<Word> {
    let mut current = args.to_vec();
    let mut seen = HashSet::new();

    for _ in 0..8 {
        let Some(first) = current.first().and_then(Word::as_bare) else {
            break;
        };
        if !seen.insert(first.to_string()) {
            break;
        }
        let Some(expansion) = aliases.get(first) else {
            break;
        };
        let Ok(tokens) = tokenize(expansion) else {
            break;
        };
        let mut alias_words: Vec<Word> = tokens
            .into_iter()
            .filter_map(|t| match t {
                Token::Word(w) => Some(w),
                _ => None,
            })
            .collect();
        if alias_words.is_empty() {
            break;
        }
        alias_words.extend(current.into_iter().skip(1));
        current = alias_words;
    }

    current
}

fn expand_command(
    spec: &CommandSpec,
    last_status: i32,
    state: &mut ShellState<'_>,
) -> Result<ExpandedCommand, ShellError> {
    let mut env_overrides = Vec::with_capacity(spec.env_overrides.len());
    for (k, v) in &spec.env_overrides {
        let val = expand_single_with(v, last_status, &mut |script| {
            eval_command_sub(script, last_status, state)
        })?;
        env_overrides.push((k.clone(), val));
    }

    let aliased_words = expand_alias_prefix(&spec.args, state.aliases);
    let mut args = Vec::with_capacity(aliased_words.len());
    for word in &aliased_words {
        expand_word_with(word, last_status, &mut args, &mut |script| {
            eval_command_sub(script, last_status, state)
        })?;
    }

    let mut redirects = Vec::with_capacity(spec.redirects.len());
    for r in &spec.redirects {
        let target = match &r.target {
            Some(word) => Some(expand_single_with(word, last_status, &mut |script| {
                eval_command_sub(script, last_status, state)
            })?),
            None => None,
        };
        redirects.push((r.kind, target));
    }

    Ok(ExpandedCommand {
        env_overrides,
        args,
        redirects,
    })
}

#[derive(Default)]
struct StdFds {
    stdin: Option<OwnedFd>,
    stdout: Option<OwnedFd>,
    stderr: Option<OwnedFd>,
}

enum OpenMode {
    Read,
    Truncate,
    Append,
}

fn open_target(path: &str, mode: OpenMode) -> Result<OwnedFd, ShellError> {
    let mut opts = OpenOptions::new();
    match mode {
        OpenMode::Read => opts.read(true),
        OpenMode::Truncate => opts.write(true).create(true).truncate(true),
        OpenMode::Append => opts.create(true).append(true),
    };
    opts.open(path)
        .map(OwnedFd::from)
        .map_err(|source| ShellError::Redirect {
            path: path.to_string(),
            source,
        })
}

fn make_here_string_fd(text: &str) -> Result<OwnedFd, ShellError> {
    let (reader, writer) = io::pipe()?;
    let mut w = File::from(OwnedFd::from(writer));
    writeln!(w, "{text}")?;
    drop(w);
    Ok(OwnedFd::from(reader))
}

fn resolve_fds(
    redirects: &[(RedirectKind, Option<String>)],
    stdin: Option<OwnedFd>,
    stdout: Option<OwnedFd>,
) -> Result<StdFds, ShellError> {
    let mut fds = StdFds {
        stdin,
        stdout,
        stderr: None,
    };

    for (kind, target) in redirects {
        let path = target.as_deref().unwrap_or_default();
        match kind {
            RedirectKind::Input => fds.stdin = Some(open_target(path, OpenMode::Read)?),
            RedirectKind::HereString => fds.stdin = Some(make_here_string_fd(path)?),
            RedirectKind::Output => fds.stdout = Some(open_target(path, OpenMode::Truncate)?),
            RedirectKind::Append => fds.stdout = Some(open_target(path, OpenMode::Append)?),
            RedirectKind::ErrOutput => fds.stderr = Some(open_target(path, OpenMode::Truncate)?),
            RedirectKind::ErrAppend => fds.stderr = Some(open_target(path, OpenMode::Append)?),
            RedirectKind::BothOutput | RedirectKind::BothAppend => {
                let mode = if *kind == RedirectKind::BothOutput {
                    OpenMode::Truncate
                } else {
                    OpenMode::Append
                };
                let fd = open_target(path, mode)?;
                fds.stderr = Some(fd.try_clone()?);
                fds.stdout = Some(fd);
            }
            RedirectKind::ErrToOut => {
                fds.stderr = Some(match &fds.stdout {
                    Some(fd) => fd.try_clone()?,
                    None => io::stdout().as_fd().try_clone_to_owned()?,
                });
            }
            RedirectKind::OutToErr => {
                fds.stdout = Some(match &fds.stderr {
                    Some(fd) => fd.try_clone()?,
                    None => io::stderr().as_fd().try_clone_to_owned()?,
                });
            }
        }
    }

    Ok(fds)
}

fn report_error(err: &ShellError, stderr: Option<OwnedFd>) {
    match stderr {
        Some(fd) => {
            let _ = writeln!(File::from(fd), "selenium: {err}");
        }
        None => eprintln!("selenium: {err}"),
    }
}

pub fn execute_pipeline(
    pipeline: &Pipeline,
    last_status: i32,
    background: bool,
    state: &mut ShellState<'_>,
) -> Result<ExecOutcome, ShellError> {
    if pipeline.commands.is_empty() {
        return Ok(ExecOutcome::Continue(last_status));
    }

    let mut expanded = Vec::with_capacity(pipeline.commands.len());
    for spec in &pipeline.commands {
        expanded.push(expand_command(spec, last_status, state)?);
    }

    // Fast path for a single non-background command: assignments, builtins, or auto-cd.
    if !background && expanded.len() == 1 {
        let cmd = &expanded[0];
        if cmd.args.is_empty() {
            // Standalone `VAR=val` assignment(s) without a command.
            resolve_fds(&cmd.redirects, None, None)?;
            for (k, v) in &cmd.env_overrides {
                unsafe {
                    env::set_var(k, v);
                }
            }
            return Ok(ExecOutcome::Continue(0));
        }

        let prog = &cmd.args[0];
        if is_builtin(prog) {
            let fds = resolve_fds(&cmd.redirects, None, None)?;
            let result = {
                let mut ctx = BuiltinEnv {
                    history: state.history,
                    z_store: state.z_store,
                    path_cache: state.path_cache,
                    aliases: state.aliases,
                    abbrs: state.abbrs,
                    dir_stack: state.dir_stack,
                    jobs: state.jobs,
                };
                match fds.stdout {
                    Some(fd) => {
                        let mut file = File::from(fd);
                        run_builtin(&cmd.args, last_status, &mut file, &mut ctx)
                    }
                    None => {
                        let mut out = io::stdout().lock();
                        let r = run_builtin(&cmd.args, last_status, &mut out, &mut ctx);
                        let _ = out.flush();
                        r
                    }
                }
            };

            return match result {
                Ok(BuiltinResult::Status(code)) => Ok(ExecOutcome::Continue(code)),
                Ok(BuiltinResult::Exit(code)) => Ok(ExecOutcome::Exit(code)),
                Ok(BuiltinResult::Source(path)) => source_file(&path, last_status, state),
                Ok(BuiltinResult::Fg(spec)) => run_fg(spec.as_deref(), state),
                Ok(BuiltinResult::Bg(spec)) => run_bg(spec.as_deref(), state),
                Ok(BuiltinResult::Setup) => {
                    if run_setup_wizard()?
                        && let Some(rc) = rc_file_path()
                        && rc.is_file()
                    {
                        return source_file(&rc, last_status, state);
                    }
                    Ok(ExecOutcome::Continue(0))
                }
                Ok(BuiltinResult::NotBuiltin) => unreachable!("checked by is_builtin"),
                Err(err) => {
                    report_error(&err, fds.stderr);
                    Ok(ExecOutcome::Continue(err.exit_status()))
                }
            };
        }

        // Zsh-style auto-cd: a lone directory name (not an executable) enters that directory.
        if cmd.args.len() == 1
            && cmd.env_overrides.is_empty()
            && should_autocd(prog, state.path_cache)
        {
            let target = Path::new(prog);
            return match change_directory(target, state.z_store) {
                Ok(_) => Ok(ExecOutcome::Continue(0)),
                Err(err) => Err(ShellError::Builtin {
                    cmd: "cd",
                    msg: format!("{prog}: {err}"),
                }),
            };
        }
    }

    run_process_pipeline(&expanded, last_status, background, state)
}

fn should_autocd(program: &str, path_cache: &mut PathCache) -> bool {
    if !autocd_enabled() {
        return false;
    }
    let path = Path::new(program);
    if !path.is_dir() {
        return false;
    }
    if program.contains('/') {
        !is_executable_file(path)
    } else {
        path_cache.resolve(program).is_none()
    }
}

fn run_fg(spec: Option<&str>, state: &mut ShellState<'_>) -> Result<ExecOutcome, ShellError> {
    let Some(idx) = state.jobs.find_index(spec) else {
        return Err(ShellError::Builtin {
            cmd: "fg",
            msg: "no such job".to_string(),
        });
    };
    state
        .jobs
        .continue_job(idx)
        .map_err(|e| ShellError::Builtin {
            cmd: "fg",
            msg: e.to_string(),
        })?;
    let job = state.jobs.remove(idx);
    eprintln!("{}", job.cmdline);

    ACTIVE_CHILD_PGID.store(job.pgid, Ordering::SeqCst);
    state.term.give_terminal_to(job.pgid);
    let waited = wait_for_pipeline(&job.pids);
    ACTIVE_CHILD_PGID.store(0, Ordering::SeqCst);
    state.term.reclaim_terminal();

    if waited.stopped {
        let id = state
            .jobs
            .add(job.pgid, job.pids, job.cmdline.clone(), JobStatus::Stopped);
        eprintln!("\n[{id}]+ Stopped\t\t{}", job.cmdline);
    }
    Ok(ExecOutcome::Continue(waited.status))
}

fn run_bg(spec: Option<&str>, state: &mut ShellState<'_>) -> Result<ExecOutcome, ShellError> {
    let Some(idx) = state.jobs.find_index(spec) else {
        return Err(ShellError::Builtin {
            cmd: "bg",
            msg: "no such job".to_string(),
        });
    };
    state
        .jobs
        .continue_job(idx)
        .map_err(|e| ShellError::Builtin {
            cmd: "bg",
            msg: e.to_string(),
        })?;
    let job = &state.jobs.list()[idx];
    eprintln!("[{}]+ {} &", job.id, job.cmdline);
    Ok(ExecOutcome::Continue(0))
}

fn run_process_pipeline(
    cmds: &[ExpandedCommand],
    last_status: i32,
    background: bool,
    state: &mut ShellState<'_>,
) -> Result<ExecOutcome, ShellError> {
    let total = cmds.len();
    let mut pids: Vec<libc::pid_t> = Vec::with_capacity(total);
    let mut prev_reader: Option<OwnedFd> = None;
    let mut pgid: libc::pid_t = 0;
    let mut spawn_err: Option<ShellError> = None;

    for (idx, cmd) in cmds.iter().enumerate() {
        let is_last = idx + 1 == total;
        let (next_reader, next_writer) = if is_last {
            (None, None)
        } else {
            match io::pipe() {
                Ok((r, w)) => (Some(OwnedFd::from(r)), Some(OwnedFd::from(w))),
                Err(err) => {
                    spawn_err = Some(err.into());
                    break;
                }
            }
        };

        let fds = match resolve_fds(&cmd.redirects, prev_reader.take(), next_writer) {
            Ok(fds) => fds,
            Err(err) => {
                spawn_err = Some(err);
                break;
            }
        };

        let spawned = if cmd.args.is_empty() {
            Err(ShellError::Exec("empty command in pipeline".to_string()))
        } else if is_builtin(&cmd.args[0]) {
            fork_builtin(cmd, fds, pgid, last_status, state)
        } else {
            spawn_external(cmd, fds, pgid, state.path_cache)
        };

        match spawned {
            Ok(pid) => {
                if pgid == 0 {
                    pgid = pid;
                    if !background {
                        ACTIVE_CHILD_PGID.store(pgid, Ordering::SeqCst);
                    }
                }
                unsafe {
                    let _ = libc::setpgid(pid, pgid);
                }
                if idx == 0 && !background {
                    state.term.give_terminal_to(pgid);
                }
                pids.push(pid);
                prev_reader = next_reader;
            }
            Err(err) => {
                spawn_err = Some(err);
                break;
            }
        }
    }

    drop(prev_reader);

    let cmdline = cmds
        .iter()
        .map(|c| c.args.join(" "))
        .collect::<Vec<_>>()
        .join(" | ");

    if background {
        if let Some(err) = spawn_err {
            return Err(err);
        }
        let id = state.jobs.add(pgid, pids, cmdline, JobStatus::Running);
        if state.term.is_interactive {
            eprintln!("[{id}] {pgid}");
        }
        return Ok(ExecOutcome::Continue(0));
    }

    let waited = wait_for_pipeline(&pids);

    ACTIVE_CHILD_PGID.store(0, Ordering::SeqCst);
    state.term.reclaim_terminal();

    if waited.interrupted && state.term.is_interactive {
        eprintln!();
    }

    if waited.stopped {
        let id = state
            .jobs
            .add(pgid, pids, cmdline.clone(), JobStatus::Stopped);
        eprintln!("\n[{id}]+ Stopped\t\t{cmdline}");
    }

    if let Some(err) = spawn_err {
        return Err(err);
    }

    Ok(ExecOutcome::Continue(waited.status))
}

struct WaitResult {
    status: i32,
    stopped: bool,
    interrupted: bool,
}

fn wait_for_pipeline(pids: &[libc::pid_t]) -> WaitResult {
    let mut result = WaitResult {
        status: 0,
        stopped: false,
        interrupted: false,
    };
    let last_pid = pids.last().copied();

    for &pid in pids {
        loop {
            let mut raw = 0;
            let rc = unsafe { libc::waitpid(pid, &mut raw, libc::WUNTRACED) };
            if rc == -1 {
                if io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                    continue;
                }
                break;
            }

            let code = if libc::WIFEXITED(raw) {
                libc::WEXITSTATUS(raw)
            } else if libc::WIFSIGNALED(raw) {
                let sig = libc::WTERMSIG(raw);
                if sig == libc::SIGINT {
                    result.interrupted = true;
                }
                128 + sig
            } else if libc::WIFSTOPPED(raw) {
                result.stopped = true;
                128 + libc::WSTOPSIG(raw)
            } else {
                continue;
            };

            if Some(pid) == last_pid || result.stopped {
                result.status = code;
            }
            break;
        }

        if result.stopped {
            break;
        }
    }

    result
}

fn spawn_external(
    cmd: &ExpandedCommand,
    fds: StdFds,
    pgid: libc::pid_t,
    path_cache: &mut PathCache,
) -> Result<libc::pid_t, ShellError> {
    let program = &cmd.args[0];
    let has_slash = program.contains('/');

    let mut command = if has_slash {
        Command::new(program)
    } else if let Some(resolved) = path_cache.resolve(program) {
        Command::new(resolved)
    } else {
        return Err(ShellError::CommandNotFound(program.clone()));
    };
    command.arg0(program).args(&cmd.args[1..]);

    for (k, v) in &cmd.env_overrides {
        command.env(k, v);
    }

    if let Some(fd) = fds.stdin {
        command.stdin(Stdio::from(fd));
    }
    if let Some(fd) = fds.stdout {
        command.stdout(Stdio::from(fd));
    }
    if let Some(fd) = fds.stderr {
        command.stderr(Stdio::from(fd));
    }

    unsafe {
        command.pre_exec(move || {
            for sig in CHILD_DEFAULT_SIGNALS {
                libc::signal(sig, libc::SIG_DFL);
            }
            let _ = libc::setpgid(0, pgid);
            Ok(())
        });
    }

    match command.spawn() {
        Ok(child) => Ok(child.id() as libc::pid_t),
        Err(err) => Err(match err.kind() {
            ErrorKind::NotFound if has_slash => {
                ShellError::Exec(format!("{program}: no such file or directory"))
            }
            ErrorKind::NotFound => ShellError::CommandNotFound(program.clone()),
            ErrorKind::PermissionDenied => {
                ShellError::Exec(format!("{program}: permission denied"))
            }
            _ => ShellError::Exec(format!("{program}: {err}")),
        }),
    }
}

fn fork_builtin(
    cmd: &ExpandedCommand,
    fds: StdFds,
    pgid: libc::pid_t,
    last_status: i32,
    state: &mut ShellState<'_>,
) -> Result<libc::pid_t, ShellError> {
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();

    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error().into());
    }

    if pid == 0 {
        unsafe {
            for sig in CHILD_DEFAULT_SIGNALS {
                libc::signal(sig, libc::SIG_DFL);
            }
            let _ = libc::setpgid(0, pgid);
            for (k, v) in &cmd.env_overrides {
                env::set_var(k, v);
            }
            if let Some(fd) = &fds.stdin {
                libc::dup2(fd.as_raw_fd(), libc::STDIN_FILENO);
            }
            if let Some(fd) = &fds.stdout {
                libc::dup2(fd.as_raw_fd(), libc::STDOUT_FILENO);
            }
            if let Some(fd) = &fds.stderr {
                libc::dup2(fd.as_raw_fd(), libc::STDERR_FILENO);
            }
        }
        drop(fds);

        let code = {
            let mut out = io::stdout().lock();
            let mut ctx = BuiltinEnv {
                history: state.history,
                z_store: state.z_store,
                path_cache: state.path_cache,
                aliases: state.aliases,
                abbrs: state.abbrs,
                dir_stack: state.dir_stack,
                jobs: state.jobs,
            };
            let code = match run_builtin(&cmd.args, last_status, &mut out, &mut ctx) {
                Ok(BuiltinResult::Status(c) | BuiltinResult::Exit(c)) => c,
                Ok(_) => 0,
                Err(err) => {
                    eprintln!("selenium: {err}");
                    err.exit_status()
                }
            };
            let _ = out.flush();
            code
        };
        unsafe { libc::_exit(code) };
    }

    Ok(pid)
}
