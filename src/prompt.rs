use std::env;
use std::fmt::Write as FmtWrite;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::line_editor::visible_width;
use crate::theme::{
    ERROR, ERROR_CONTAINER_RGB, ICON_ERR, ON_ERROR_CONTAINER_RGB, ON_PRIMARY_CONTAINER_RGB,
    ON_SECONDARY_CONTAINER_RGB, ON_TERTIARY_CONTAINER_RGB, OUTLINE, PRIMARY, PRIMARY_CONTAINER_RGB,
    RESET, SECONDARY_CONTAINER_RGB, TERTIARY_CONTAINER_RGB, icon_clock, icon_dir, icon_git,
    icon_jobs, nerd_font_enabled, one_line_prompt, push_pill,
};

const DURATION_THRESHOLD: Duration = Duration::from_millis(500);

/// Fast, non-blocking Material 3 prompt renderer with reusable buffers.
pub struct Prompt {
    header_buf: String,
    right_buf: String,
    prefix_buf: String,
    chip_buf: String,
    git_buf: String,
    probe_path: PathBuf,
    home: Option<String>,
}

impl Default for Prompt {
    fn default() -> Self {
        Self::new()
    }
}

impl Prompt {
    pub fn new() -> Self {
        Self {
            header_buf: String::with_capacity(256),
            right_buf: String::with_capacity(128),
            prefix_buf: String::with_capacity(64),
            chip_buf: String::with_capacity(128),
            git_buf: String::with_capacity(128),
            probe_path: PathBuf::with_capacity(256),
            home: env::var("HOME").ok(),
        }
    }

    /// Formats the two-line Material You 3 prompt:
    /// - Line 1 (header): rounded tonal pills (`path`, `git branch`) + right-aligned (`jobs`, `duration`, `error`)
    /// - Line 2 (input prefix): rounded connector `╰─❯ ` colored by last exit status
    pub fn format_two_line(
        &mut self,
        cwd: &Path,
        last_status: i32,
        last_duration: Option<Duration>,
        active_jobs: usize,
        term_cols: usize,
    ) -> (&str, &str) {
        self.header_buf.clear();
        self.right_buf.clear();
        self.prefix_buf.clear();

        self.chip_buf.clear();
        if nerd_font_enabled() {
            self.chip_buf.push_str(icon_dir());
            self.chip_buf.push(' ');
        }
        write_compact_path(&mut self.chip_buf, cwd, self.home.as_deref());
        push_pill(
            &mut self.header_buf,
            PRIMARY_CONTAINER_RGB,
            ON_PRIMARY_CONTAINER_RGB,
            &self.chip_buf,
        );

        if let Some(git_ref) = read_git_ref(cwd, &mut self.probe_path, &mut self.git_buf) {
            self.header_buf.push(' ');
            self.chip_buf.clear();
            self.chip_buf.push_str(icon_git());
            self.chip_buf.push(' ');
            self.chip_buf.push_str(git_ref);
            push_pill(
                &mut self.header_buf,
                SECONDARY_CONTAINER_RGB,
                ON_SECONDARY_CONTAINER_RGB,
                &self.chip_buf,
            );
        }

        if one_line_prompt() {
            let chevron_color = if last_status == 0 { PRIMARY } else { ERROR };
            self.prefix_buf.push_str(&self.header_buf);
            self.prefix_buf.push(' ');
            self.prefix_buf.push_str(chevron_color);
            self.prefix_buf.push_str("❯ ");
            self.prefix_buf.push_str(RESET);
            self.header_buf.clear();
            return (&self.header_buf, &self.prefix_buf);
        }

        if active_jobs > 0 {
            self.chip_buf.clear();
            let _ = write!(self.chip_buf, "{} {active_jobs}", icon_jobs());
            push_pill(
                &mut self.right_buf,
                SECONDARY_CONTAINER_RGB,
                ON_SECONDARY_CONTAINER_RGB,
                &self.chip_buf,
            );
        }

        if let Some(dur) = last_duration
            && dur >= DURATION_THRESHOLD
        {
            if !self.right_buf.is_empty() {
                self.right_buf.push(' ');
            }
            self.chip_buf.clear();
            self.chip_buf.push_str(icon_clock());
            self.chip_buf.push(' ');
            write_duration(&mut self.chip_buf, dur);
            push_pill(
                &mut self.right_buf,
                TERTIARY_CONTAINER_RGB,
                ON_TERTIARY_CONTAINER_RGB,
                &self.chip_buf,
            );
        }

        if last_status != 0 {
            if !self.right_buf.is_empty() {
                self.right_buf.push(' ');
            }
            self.chip_buf.clear();
            let _ = write!(self.chip_buf, "{ICON_ERR} {last_status}");
            push_pill(
                &mut self.right_buf,
                ERROR_CONTAINER_RGB,
                ON_ERROR_CONTAINER_RGB,
                &self.chip_buf,
            );
        }

        if !self.right_buf.is_empty() {
            let left_w = visible_width(&self.header_buf);
            let right_w = visible_width(&self.right_buf);
            if term_cols > left_w + right_w + 1 {
                let pad = term_cols - left_w - right_w;
                for _ in 0..pad {
                    self.header_buf.push(' ');
                }
            } else {
                self.header_buf.push(' ');
            }
            self.header_buf.push_str(&self.right_buf);
        }

        let chevron_color = if last_status == 0 { PRIMARY } else { ERROR };
        self.prefix_buf.push_str(OUTLINE);
        self.prefix_buf.push_str("╰─");
        self.prefix_buf.push_str(chevron_color);
        self.prefix_buf.push_str("❯ ");
        self.prefix_buf.push_str(RESET);

        (&self.header_buf, &self.prefix_buf)
    }

    /// Single-string convenience formatter (used in unit tests).
    pub fn format_prompt(
        &mut self,
        cwd: &Path,
        last_status: i32,
        last_duration: Option<Duration>,
    ) -> &str {
        let _ = self.format_two_line(cwd, last_status, last_duration, 0, 80);
        self.header_buf.push('\n');
        self.header_buf.push_str(&self.prefix_buf);
        &self.header_buf
    }

    /// Renders a single-line fallback prompt into `writer`.
    pub fn render<W: Write>(
        &mut self,
        writer: &mut W,
        last_status: i32,
        last_duration: Option<Duration>,
    ) -> io::Result<()> {
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let formatted = self.format_prompt(&cwd, last_status, last_duration);
        writer.write_all(formatted.as_bytes())?;
        writer.flush()
    }
}

/// Walks up from `cwd` within the same filesystem mount (`st_dev`) to locate
/// `.git/HEAD` (supporting both standard `.git` directories and worktree/submodule
/// `.git` files with `gitdir: ...`).
fn read_git_ref<'a>(
    cwd: &Path,
    probe_path: &mut PathBuf,
    git_buf: &'a mut String,
) -> Option<&'a str> {
    let start_dev = fs::metadata(cwd).ok()?.dev();

    for dir in cwd.ancestors() {
        if let Ok(meta) = fs::metadata(dir) {
            if meta.dev() != start_dev {
                break;
            }
        } else {
            break;
        }

        probe_path.clear();
        probe_path.push(dir);
        probe_path.push(".git");

        let Ok(git_meta) = fs::metadata(&*probe_path) else {
            continue;
        };

        if git_meta.is_dir() {
            probe_path.push("HEAD");
        } else if git_meta.is_file() {
            read_file_into(probe_path, git_buf).ok()?;
            let raw_gitdir = git_buf
                .lines()
                .next()?
                .trim()
                .strip_prefix("gitdir:")?
                .trim();

            probe_path.clear();
            if Path::new(raw_gitdir).is_absolute() {
                probe_path.push(raw_gitdir);
            } else {
                probe_path.push(dir);
                probe_path.push(raw_gitdir);
            }
            probe_path.push("HEAD");
        } else {
            continue;
        }

        read_file_into(probe_path, git_buf).ok()?;
        return parse_git_head(git_buf);
    }

    None
}

fn read_file_into(path: &Path, buf: &mut String) -> io::Result<()> {
    buf.clear();
    let mut file = File::open(path)?;
    file.read_to_string(buf)?;
    Ok(())
}

fn parse_git_head(content: &str) -> Option<&str> {
    let trimmed = content.trim();
    if let Some(branch) = trimmed.strip_prefix("ref: refs/heads/") {
        return Some(branch);
    }
    if let Some(other_ref) = trimmed.strip_prefix("ref: ") {
        return Some(other_ref);
    }
    if trimmed.len() >= 7 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(&trimmed[..7]);
    }
    None
}

fn write_compact_path(out: &mut String, cwd: &Path, home: Option<&str>) {
    let cwd_str = cwd.to_string_lossy();
    if let Some(home_dir) = home.filter(|h| !h.is_empty()) {
        if cwd_str == home_dir {
            out.push('~');
            return;
        }
        if let Some(rest) = cwd_str.strip_prefix(home_dir)
            && rest.starts_with('/')
        {
            out.push('~');
            out.push_str(rest);
            return;
        }
    }
    out.push_str(&cwd_str);
}

fn write_duration(out: &mut String, dur: Duration) {
    let millis = dur.as_millis();
    if millis < 1_000 {
        let _ = write!(out, "{millis}ms");
    } else if millis < 60_000 {
        let secs = dur.as_secs_f64();
        let _ = write!(out, "{secs:.1}s");
    } else {
        let total_secs = dur.as_secs();
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        let _ = write!(out, "{mins}m {secs}s");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "selenium_prompt_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn compacts_home_path_safely() {
        let mut s = String::new();
        write_compact_path(&mut s, Path::new("/home/alice"), Some("/home/alice"));
        assert_eq!(s, "~");

        s.clear();
        write_compact_path(
            &mut s,
            Path::new("/home/alice/projects/app"),
            Some("/home/alice"),
        );
        assert_eq!(s, "~/projects/app");

        s.clear();
        write_compact_path(&mut s, Path::new("/home/alice2/work"), Some("/home/alice"));
        assert_eq!(s, "/home/alice2/work");
    }

    #[test]
    fn parses_git_head_branch_and_detached_hash() {
        assert_eq!(parse_git_head("ref: refs/heads/main\n"), Some("main"));
        assert_eq!(
            parse_git_head("ref: refs/heads/feat/fast-prompt\n"),
            Some("feat/fast-prompt")
        );
        assert_eq!(
            parse_git_head("0123456789abcdef0123456789abcdef01234567\n"),
            Some("0123456")
        );
    }

    #[test]
    fn reads_git_branch_from_nested_dir_and_worktree_file() {
        let repo = unique_dir("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/develop\n").unwrap();
        let nested = repo.join("src/deep");
        fs::create_dir_all(&nested).unwrap();

        let mut prompt = Prompt::new();
        let rendered = prompt.format_prompt(&nested, 0, None).to_string();
        assert!(rendered.contains("develop"), "rendered: {rendered}");

        let wt = unique_dir("worktree");
        let real_gitdir = unique_dir("real_gitdir");
        fs::write(
            real_gitdir.join("HEAD"),
            "abcdef1234567890abcdef1234567890abcdef12\n",
        )
        .unwrap();
        fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", real_gitdir.display()),
        )
        .unwrap();
        let wt_sub = wt.join("pkg");
        fs::create_dir_all(&wt_sub).unwrap();

        let rendered_wt = prompt.format_prompt(&wt_sub, 0, None).to_string();
        assert!(rendered_wt.contains("abcdef1"), "rendered: {rendered_wt}");

        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&wt);
        let _ = fs::remove_dir_all(&real_gitdir);
    }

    #[test]
    fn formats_duration_threshold_and_exit_status() {
        let mut prompt = Prompt::new();
        let dir = Path::new("/tmp");

        let fast = prompt
            .format_prompt(dir, 0, Some(Duration::from_millis(250)))
            .to_string();
        assert!(!fast.contains("ms"), "should hide < 500ms: {fast}");
        assert!(!fast.contains("✗"), "should hide 0 status: {fast}");

        let slow_err = prompt
            .format_prompt(dir, 127, Some(Duration::from_millis(1250)))
            .to_string();
        assert!(
            slow_err.contains("1.2s") || slow_err.contains("1.3s"),
            "rendered: {slow_err}"
        );
        assert!(slow_err.contains("✗ 127"), "rendered: {slow_err}");
    }
}
