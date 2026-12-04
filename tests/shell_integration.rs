use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn shell_bin() -> &'static str {
    env!("CARGO_BIN_EXE_selenium")
}

fn run_shell_with_xdg(script: &str, xdg_data_home: &std::path::Path) -> std::process::Output {
    let mut child = Command::new(shell_bin())
        .env("XDG_DATA_HOME", xdg_data_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn selenium");

    child
        .stdin
        .as_mut()
        .expect("stdin piped")
        .write_all(script.as_bytes())
        .expect("failed to write script");

    child.wait_with_output().expect("failed to wait on shell")
}

fn run_shell(script: &str) -> std::process::Output {
    let xdg = unique_temp_dir("xdg");
    let out = run_shell_with_xdg(script, &xdg);
    let _ = fs::remove_dir_all(&xdg);
    out
}

fn unique_temp_dir(label: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "selenium_test_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn executes_quotes_and_multi_stage_pipeline() {
    let out = run_shell("printf 'cherry\\napple\\nbanana\\n' | sort | tr 'a-z' 'A-Z'\n");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "APPLE\nBANANA\nCHERRY\n"
    );
}

#[test]
fn executes_redirections_overwrite_append_and_input() {
    let dir = unique_temp_dir("redir");
    let file = dir.join("data.txt");
    let out_file = dir.join("out.txt");

    let script = format!(
        "echo first > '{f}'\necho second >> '{f}'\ncat < '{f}' | tr 'a-z' 'A-Z' > '{o}'\ncat '{o}'\n",
        f = file.display(),
        o = out_file.display()
    );

    let out = run_shell(&script);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "FIRST\nSECOND\n");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn builtin_cd_changes_working_directory() {
    let dir = unique_temp_dir("cd");
    let canonical = fs::canonicalize(&dir).expect("canonicalize temp dir");

    let script = format!("cd '{}'\npwd\n", canonical.display());
    let out = run_shell(&script);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        canonical.to_string_lossy()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn builtin_exit_propagates_explicit_and_last_status() {
    let out = run_shell("exit 42\necho should_not_run\n");
    assert_eq!(out.status.code(), Some(42));
    assert!(out.stdout.is_empty());

    let out2 = run_shell("false\nexit\n");
    assert_eq!(out2.status.code(), Some(1));
}

#[test]
fn sigint_kills_child_but_keeps_shell_alive() {
    let mut child = Command::new(shell_bin())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn selenium");

    let shell_pid = child.id() as libc::pid_t;
    let mut stdin = child.stdin.take().expect("stdin piped");

    // Start a long-running child process inside the shell.
    writeln!(stdin, "sleep 30").expect("write sleep");
    stdin.flush().expect("flush sleep");

    // Give the shell time to spawn `sleep 30`.
    thread::sleep(Duration::from_millis(200));

    // Send SIGINT to the shell; it must terminate `sleep 30` and stay alive.
    unsafe {
        libc::kill(shell_pid, libc::SIGINT);
    }

    thread::sleep(Duration::from_millis(150));

    // Verify the shell is still alive and executes subsequent commands.
    writeln!(stdin, "echo still_alive").expect("write echo");
    writeln!(stdin, "exit 0").expect("write exit");
    drop(stdin);

    let out = child.wait_with_output().expect("wait on shell");
    assert!(
        out.status.success(),
        "shell should stay alive and exit 0, got {:?}, stderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "still_alive\n");
}

#[test]
fn builtin_export_and_unset_modify_child_environment() {
    let out = run_shell(
        "export SELENIUM_TEST_VAR=hello_env\nprintenv SELENIUM_TEST_VAR\nunset SELENIUM_TEST_VAR\nprintenv SELENIUM_TEST_VAR\n",
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hello_env\n");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn export_path_invalidates_cache_and_respects_priority() {
    let dir1 = unique_temp_dir("path1");
    let dir2 = unique_temp_dir("path2");

    let bin1 = dir1.join("demo_tool");
    let bin2 = dir2.join("demo_tool");
    fs::write(&bin1, "#!/bin/sh\necho from_dir1\n").unwrap();
    fs::write(&bin2, "#!/bin/sh\necho from_dir2\n").unwrap();
    fs::set_permissions(&bin1, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&bin2, fs::Permissions::from_mode(0o755)).unwrap();

    let script = format!(
        "export PATH='{d1}:{d2}'\ndemo_tool\nexport PATH='{d2}:{d1}'\ndemo_tool\n",
        d1 = dir1.display(),
        d2 = dir2.display()
    );

    let out = run_shell(&script);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "from_dir1\nfrom_dir2\n"
    );

    let _ = fs::remove_dir_all(&dir1);
    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn builtin_z_tracks_cd_and_persists_across_sessions() {
    let xdg = unique_temp_dir("z_xdg");
    let base = unique_temp_dir("z_dirs");
    let project_dir = base.join("my_rust_project");
    let other_dir = base.join("other_place");
    fs::create_dir_all(&project_dir).unwrap();
    fs::create_dir_all(&other_dir).unwrap();
    let canonical_project = fs::canonicalize(&project_dir).unwrap();

    // Session 1: visit project_dir and other_dir via `cd`.
    let script1 = format!(
        "cd '{}'\ncd '{}'\n",
        project_dir.display(),
        other_dir.display()
    );
    let out1 = run_shell_with_xdg(&script1, &xdg);
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );

    // Session 2: jump directly via `z rust_proj` using persisted frecency DB.
    let out2 = run_shell_with_xdg("z rust_proj\npwd\n", &xdg);
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out2.stdout).trim(),
        canonical_project.to_string_lossy()
    );

    let _ = fs::remove_dir_all(&xdg);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn builtin_history_records_and_persists_commands() {
    let xdg = unique_temp_dir("hist_xdg");

    let out1 = run_shell_with_xdg("echo one\necho two\n", &xdg);
    assert!(out1.status.success());

    let out2 = run_shell_with_xdg("history\n", &xdg);
    assert!(out2.status.success());
    let stdout = String::from_utf8_lossy(&out2.stdout);
    assert!(stdout.contains("echo one"), "stdout: {stdout}");
    assert!(stdout.contains("echo two"), "stdout: {stdout}");

    let _ = fs::remove_dir_all(&xdg);
}

#[test]
fn executes_and_or_semicolon_chains_including_cd() {
    let base = unique_temp_dir("chains");
    let sub = base.join("nested_dir");

    let script = format!(
        "mkdir -p '{s}' && cd '{s}'\npwd\nfalse && echo skipped\nfalse || echo recovered\necho first; echo second\n",
        s = sub.display()
    );
    let out = run_shell(&script);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let canonical_sub = fs::canonicalize(&sub).unwrap();
    let expected = format!("{}\nrecovered\nfirst\nsecond\n", canonical_sub.display());
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn expands_vars_tilde_and_globs_respecting_quotes() {
    let dir = unique_temp_dir("expand");
    fs::write(dir.join("a.txt"), "").unwrap();
    fs::write(dir.join("b.txt"), "").unwrap();

    let script = format!(
        "export GREET=hello\necho $GREET ${{GREET}}_world '$GREET'\nfalse\necho $?\necho {d}/*.txt\n",
        d = dir.display()
    );
    let out = run_shell(&script);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let expected = format!(
        "hello hello_world $GREET\n1\n{d}/a.txt {d}/b.txt\n",
        d = dir.display()
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn redirects_stderr_and_combines_fds_and_reports_path_on_error() {
    let dir = unique_temp_dir("stderr_redir");
    let err_file = dir.join("err.txt");
    let both_file = dir.join("both.txt");

    let script = format!(
        "ls /nonexistent_selenium_xyz 2> '{e}'\n\
         echo ok\n\
         sh -c 'echo out_msg; echo err_msg >&2' &> '{b}'\n\
         cat '{b}'\n",
        e = err_file.display(),
        b = both_file.display(),
    );
    let out = run_shell(&script);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ok\n"), "stdout: {stdout}");
    assert!(stdout.contains("out_msg\n"), "stdout: {stdout}");
    assert!(stdout.contains("err_msg\n"), "stdout: {stdout}");
    assert!(!fs::read_to_string(&err_file).unwrap().is_empty());

    // Redirect error must include the failing path.
    let bad = run_shell("echo a > /nonexistent_selenium_dir/file.txt\n");
    assert_eq!(bad.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        stderr.contains("/nonexistent_selenium_dir/file.txt"),
        "stderr: {stderr}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn runs_builtins_inside_pipelines_without_mutating_parent() {
    let out = run_shell("echo first_cmd\nhistory | head -n 1\n");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("first_cmd"), "stdout: {stdout}");

    // `cd /tmp | cat` must NOT change parent shell's cwd.
    let start_dir = unique_temp_dir("pipe_cd");
    let canonical_start = fs::canonicalize(&start_dir).unwrap();
    let script = format!("cd '{}'\ncd /tmp | cat\npwd\n", canonical_start.display());
    let out2 = run_shell(&script);
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out2.stdout).trim(),
        canonical_start.to_string_lossy()
    );

    let _ = fs::remove_dir_all(&start_dir);
}

#[test]
fn background_jobs_and_unbuffered_script_stdin() {
    let bg = run_shell("sleep 0 &\njobs\n");
    assert!(
        bg.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&bg.stderr)
    );

    // Unbuffered stdin: `cat` must read `hello_for_cat` from the remaining script input.
    let cat_out = run_shell("cat\nhello_for_cat\n");
    assert!(
        cat_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cat_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&cat_out.stdout), "hello_for_cat\n");
}

#[test]
fn supports_command_sub_here_string_and_inline_env() {
    let out = run_shell(
        "echo \"sub:$(echo hi)\"\n\
         cat <<< 'from_herestring'\n\
         INLINE_VAR=one_shot printenv INLINE_VAR\n\
         printenv INLINE_VAR\n",
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "sub:hi\nfrom_herestring\none_shot\n"
    );
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn supports_alias_source_type_and_abbr() {
    let dir = unique_temp_dir("rc");
    let rc_file = dir.join("myrc");
    fs::write(
        &rc_file,
        "alias greet='echo hello_alias'\nabbr gs='git status'\n",
    )
    .unwrap();

    let script = format!(
        "source '{}'\ngreet world\ntype greet\ntype gs\ntype cd\nunalias greet\n",
        rc_file.display()
    );
    let out = run_shell(&script);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("hello_alias world"), "stdout: {stdout}");
    assert!(stdout.contains("alias"), "stdout: {stdout}");
    assert!(stdout.contains("abbr"), "stdout: {stdout}");
    assert!(stdout.contains("shell builtin"), "stdout: {stdout}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn supports_zsh_autocd_pushd_popd_and_globstar() {
    let base = unique_temp_dir("zsh");
    let sub = base.join("sub_dir/nested");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("deep.txt"), "").unwrap();

    let canonical_base = fs::canonicalize(&base).unwrap();
    let canonical_sub = fs::canonicalize(&sub).unwrap();

    let script = format!(
        "cd '{b}'\n\
         sub_dir/nested\n\
         pwd\n\
         pushd '{b}' > /dev/null\n\
         pwd\n\
         popd > /dev/null\n\
         pwd\n\
         echo {b}/**/*.txt\n",
        b = canonical_base.display()
    );
    let out = run_shell(&script);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let expected = format!(
        "{s}\n{b}\n{s}\n{s}/deep.txt\n",
        b = canonical_base.display(),
        s = canonical_sub.display()
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);

    let _ = fs::remove_dir_all(&base);
}
