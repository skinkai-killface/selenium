use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::config::{AbbrMap, AliasMap, DirStack, is_valid_identifier};
use crate::error::ShellError;
use crate::history::History;
use crate::jobs::{JobStatus, JobTable};
use crate::path_cache::PathCache;
use crate::theme::{PRIMARY, RESET, SYN_CMD_VALID, SYN_STRING, SYN_VAR};
use crate::z_jump::ZStore;

pub const BUILTIN_NAMES: &[&str] = &[
    "cd", "exit", "export", "unset", "z", "history", "alias", "unalias", "abbr", "type", "which",
    "source", ".", "jobs", "fg", "bg", "pushd", "popd", "dirs", "setup",
];

/// Result of attempting to run a builtin command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltinResult {
    NotBuiltin,
    Status(i32),
    Exit(i32),
    Source(PathBuf),
    Fg(Option<String>),
    Bg(Option<String>),
    Setup,
}

/// Returns true if the command name corresponds to a shell builtin.
pub fn is_builtin(name: &str) -> bool {
    BUILTIN_NAMES.contains(&name)
}

pub struct BuiltinEnv<'a> {
    pub history: &'a History,
    pub z_store: &'a mut ZStore,
    pub path_cache: &'a mut PathCache,
    pub aliases: &'a mut AliasMap,
    pub abbrs: &'a mut AbbrMap,
    pub dir_stack: &'a mut DirStack,
    pub jobs: &'a JobTable,
}

/// Executes a builtin command in the current shell process.
pub fn run_builtin<W: Write>(
    args: &[String],
    last_status: i32,
    stdout: &mut W,
    ctx: &mut BuiltinEnv<'_>,
) -> Result<BuiltinResult, ShellError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Ok(BuiltinResult::NotBuiltin);
    };

    match cmd {
        "cd" => run_cd(&args[1..], stdout, ctx.z_store).map(BuiltinResult::Status),
        "exit" => run_exit(&args[1..], last_status),
        "export" => run_export(&args[1..], stdout).map(BuiltinResult::Status),
        "unset" => run_unset(&args[1..]).map(BuiltinResult::Status),
        "z" => run_z(&args[1..], stdout, ctx.z_store).map(BuiltinResult::Status),
        "history" => run_history(stdout, ctx.history).map(BuiltinResult::Status),
        "alias" => run_alias(&args[1..], stdout, ctx.aliases).map(BuiltinResult::Status),
        "unalias" => run_unalias(&args[1..], ctx.aliases).map(BuiltinResult::Status),
        "abbr" => run_abbr(&args[1..], stdout, ctx.abbrs).map(BuiltinResult::Status),
        "type" | "which" => run_type(&args[1..], stdout, ctx.aliases, ctx.abbrs, ctx.path_cache)
            .map(BuiltinResult::Status),
        "source" | "." => run_source(&args[1..]),
        "jobs" => run_jobs(stdout, ctx.jobs).map(BuiltinResult::Status),
        "fg" => Ok(BuiltinResult::Fg(args.get(1).cloned())),
        "bg" => Ok(BuiltinResult::Bg(args.get(1).cloned())),
        "pushd" => {
            run_pushd(&args[1..], stdout, ctx.dir_stack, ctx.z_store).map(BuiltinResult::Status)
        }
        "popd" => run_popd(stdout, ctx.dir_stack, ctx.z_store).map(BuiltinResult::Status),
        "dirs" => run_dirs(stdout, ctx.dir_stack).map(BuiltinResult::Status),
        "setup" => Ok(BuiltinResult::Setup),
        _ => Ok(BuiltinResult::NotBuiltin),
    }
}

pub fn change_directory(target: &Path, z_store: &mut ZStore) -> Result<PathBuf, std::io::Error> {
    let prev_dir = env::current_dir().ok();
    env::set_current_dir(target)?;
    let new_dir = env::current_dir()?;

    // SAFETY: Shell execution is single-threaded when running builtins.
    unsafe {
        if let Some(old) = prev_dir {
            env::set_var("OLDPWD", old);
        }
        env::set_var("PWD", &new_dir);
    }

    z_store.record(&new_dir);
    Ok(new_dir)
}

fn expand_tilde_path(raw: &str) -> Result<PathBuf, ShellError> {
    if raw == "~" {
        return env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| ShellError::Builtin {
                cmd: "cd",
                msg: "HOME not set".to_string(),
            });
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| ShellError::Builtin {
                cmd: "cd",
                msg: "HOME not set".to_string(),
            })?;
        return Ok(home.join(rest));
    }
    Ok(PathBuf::from(raw))
}

fn run_cd<W: Write>(
    args: &[String],
    stdout: &mut W,
    z_store: &mut ZStore,
) -> Result<i32, ShellError> {
    if args.len() > 1 {
        return Err(ShellError::Builtin {
            cmd: "cd",
            msg: "too many arguments".to_string(),
        });
    }

    let mut print_dir = false;

    let target: PathBuf = match args.first().map(String::as_str) {
        None => expand_tilde_path("~")?,
        Some("-") => {
            print_dir = true;
            env::var_os("OLDPWD")
                .map(PathBuf::from)
                .ok_or_else(|| ShellError::Builtin {
                    cmd: "cd",
                    msg: "OLDPWD not set".to_string(),
                })?
        }
        Some(path) => expand_tilde_path(path)?,
    };

    let new_dir = change_directory(&target, z_store).map_err(|err| ShellError::Builtin {
        cmd: "cd",
        msg: format!("{}: {err}", target.display()),
    })?;

    if print_dir {
        let _ = writeln!(stdout, "{}", new_dir.display());
    }

    Ok(0)
}

fn run_pushd<W: Write>(
    args: &[String],
    stdout: &mut W,
    dir_stack: &mut DirStack,
    z_store: &mut ZStore,
) -> Result<i32, ShellError> {
    let target = match args.first().map(String::as_str) {
        Some(raw) => expand_tilde_path(raw)?,
        None => {
            return Err(ShellError::Builtin {
                cmd: "pushd",
                msg: "expected directory argument".to_string(),
            });
        }
    };
    let prev = env::current_dir().map_err(|e| ShellError::Builtin {
        cmd: "pushd",
        msg: e.to_string(),
    })?;
    let new_dir = change_directory(&target, z_store).map_err(|err| ShellError::Builtin {
        cmd: "pushd",
        msg: format!("{}: {err}", target.display()),
    })?;
    dir_stack.push(prev);
    let _ = writeln!(stdout, "{}", new_dir.display());
    Ok(0)
}

fn run_popd<W: Write>(
    stdout: &mut W,
    dir_stack: &mut DirStack,
    z_store: &mut ZStore,
) -> Result<i32, ShellError> {
    let Some(target) = dir_stack.pop() else {
        return Err(ShellError::Builtin {
            cmd: "popd",
            msg: "directory stack empty".to_string(),
        });
    };
    let new_dir = change_directory(&target, z_store).map_err(|err| ShellError::Builtin {
        cmd: "popd",
        msg: format!("{}: {err}", target.display()),
    })?;
    let _ = writeln!(stdout, "{}", new_dir.display());
    Ok(0)
}

fn run_dirs<W: Write>(stdout: &mut W, dir_stack: &DirStack) -> Result<i32, ShellError> {
    if let Ok(cwd) = env::current_dir() {
        write!(stdout, "{}", cwd.display())?;
    }
    for d in dir_stack.entries().iter().rev() {
        write!(stdout, " {}", d.display())?;
    }
    writeln!(stdout)?;
    Ok(0)
}

fn run_z<W: Write>(
    args: &[String],
    stdout: &mut W,
    z_store: &mut ZStore,
) -> Result<i32, ShellError> {
    if args.is_empty() {
        for (score, dir) in z_store.top_entries(15) {
            writeln!(stdout, "{score:>7.1}  {}", dir.display())?;
        }
        return Ok(0);
    }

    let target = if args.len() == 1 && Path::new(&args[0]).is_dir() {
        PathBuf::from(&args[0])
    } else {
        let cur = env::current_dir().ok();
        z_store
            .query(args, cur.as_deref())
            .ok_or_else(|| ShellError::Builtin {
                cmd: "z",
                msg: format!("no matching directory for `{}`", args.join(" ")),
            })?
    };

    change_directory(&target, z_store).map_err(|err| ShellError::Builtin {
        cmd: "z",
        msg: format!("{}: {err}", target.display()),
    })?;

    Ok(0)
}

fn run_history<W: Write>(stdout: &mut W, history: &History) -> Result<i32, ShellError> {
    for (idx, entry) in history.entries().iter().enumerate() {
        writeln!(stdout, "{:>5}  {entry}", idx + 1)?;
    }
    Ok(0)
}

fn run_alias<W: Write>(
    args: &[String],
    stdout: &mut W,
    aliases: &mut AliasMap,
) -> Result<i32, ShellError> {
    if args.is_empty() {
        for (name, val) in aliases.sorted_entries() {
            writeln!(stdout, "alias {name}='{val}'")?;
        }
        return Ok(0);
    }
    for arg in args {
        if let Some((name, val)) = arg.split_once('=') {
            if name.is_empty() {
                return Err(ShellError::Builtin {
                    cmd: "alias",
                    msg: format!("invalid alias `{arg}`"),
                });
            }
            aliases.set(name.to_string(), val.to_string());
        } else if let Some(val) = aliases.get(arg) {
            writeln!(stdout, "alias {arg}='{val}'")?;
        } else {
            return Err(ShellError::Builtin {
                cmd: "alias",
                msg: format!("{arg}: not found"),
            });
        }
    }
    Ok(0)
}

fn run_unalias(args: &[String], aliases: &mut AliasMap) -> Result<i32, ShellError> {
    let mut status = 0;
    for arg in args {
        if !aliases.remove(arg) {
            status = 1;
        }
    }
    Ok(status)
}

fn run_abbr<W: Write>(
    args: &[String],
    stdout: &mut W,
    abbrs: &mut AbbrMap,
) -> Result<i32, ShellError> {
    if args.is_empty() {
        for (name, val) in abbrs.sorted_entries() {
            writeln!(stdout, "abbr {name}='{val}'")?;
        }
        return Ok(0);
    }
    if args.first().map(String::as_str) == Some("-e") {
        for name in &args[1..] {
            abbrs.remove(name);
        }
        return Ok(0);
    }
    for arg in args {
        if let Some((name, val)) = arg.split_once('=') {
            if !name.is_empty() {
                abbrs.set(name.to_string(), val.to_string());
            }
        } else if let Some(val) = abbrs.get(arg) {
            writeln!(stdout, "abbr {arg}='{val}'")?;
        }
    }
    Ok(0)
}

fn run_type<W: Write>(
    args: &[String],
    stdout: &mut W,
    aliases: &AliasMap,
    abbrs: &AbbrMap,
    path_cache: &mut PathCache,
) -> Result<i32, ShellError> {
    let mut status = 0;
    for arg in args {
        if let Some(expansion) = aliases.get(arg) {
            writeln!(
                stdout,
                "{PRIMARY}{arg}{RESET} is an {SYN_STRING}alias{RESET} for `{expansion}`"
            )?;
        } else if let Some(expansion) = abbrs.get(arg) {
            writeln!(
                stdout,
                "{PRIMARY}{arg}{RESET} is an {SYN_VAR}abbr{RESET} for `{expansion}`"
            )?;
        } else if is_builtin(arg) {
            writeln!(
                stdout,
                "{PRIMARY}{arg}{RESET} is a {SYN_CMD_VALID}shell builtin{RESET}"
            )?;
        } else if let Some(path) = path_cache.resolve(arg) {
            writeln!(
                stdout,
                "{PRIMARY}{arg}{RESET} is {SYN_CMD_VALID}{}{RESET}",
                path.display()
            )?;
        } else {
            writeln!(stdout, "{arg}: not found")?;
            status = 1;
        }
    }
    Ok(status)
}

fn run_source(args: &[String]) -> Result<BuiltinResult, ShellError> {
    let Some(path) = args.first() else {
        return Err(ShellError::Builtin {
            cmd: "source",
            msg: "filename argument required".to_string(),
        });
    };
    Ok(BuiltinResult::Source(expand_tilde_path(path)?))
}

fn run_jobs<W: Write>(stdout: &mut W, jobs: &JobTable) -> Result<i32, ShellError> {
    for job in jobs.list() {
        let status = match job.status {
            JobStatus::Running => "Running",
            JobStatus::Stopped => "Stopped",
        };
        writeln!(
            stdout,
            "[{}]  {status:<10} {}  (pgid {})",
            job.id, job.cmdline, job.pgid
        )?;
    }
    Ok(0)
}

fn run_exit(args: &[String], last_status: i32) -> Result<BuiltinResult, ShellError> {
    if args.len() > 1 {
        return Err(ShellError::Builtin {
            cmd: "exit",
            msg: "too many arguments".to_string(),
        });
    }

    let code = match args.first() {
        None => last_status,
        Some(raw) => raw.parse::<i32>().map_err(|_| ShellError::Builtin {
            cmd: "exit",
            msg: format!("numeric argument required: {raw}"),
        })?,
    };

    Ok(BuiltinResult::Exit(code))
}

fn run_export<W: Write>(args: &[String], stdout: &mut W) -> Result<i32, ShellError> {
    if args.is_empty() {
        let mut vars: Vec<(String, String)> = env::vars().collect();
        vars.sort_by(|a, b| a.0.cmp(&b.0));
        for (key, val) in vars {
            writeln!(stdout, "export {key}={val}")?;
        }
        return Ok(0);
    }

    for arg in args {
        if let Some((key, val)) = arg.split_once('=') {
            if !is_valid_identifier(key) {
                return Err(ShellError::Builtin {
                    cmd: "export",
                    msg: format!("not a valid identifier: `{arg}`"),
                });
            }
            unsafe {
                env::set_var(key, val);
            }
        } else if !is_valid_identifier(arg) {
            return Err(ShellError::Builtin {
                cmd: "export",
                msg: format!("not a valid identifier: `{arg}`"),
            });
        }
    }

    Ok(0)
}

fn run_unset(args: &[String]) -> Result<i32, ShellError> {
    for arg in args {
        if !is_valid_identifier(arg) {
            return Err(ShellError::Builtin {
                cmd: "unset",
                msg: format!("not a valid identifier: `{arg}`"),
            });
        }
        unsafe {
            env::remove_var(arg);
        }
    }

    Ok(0)
}
