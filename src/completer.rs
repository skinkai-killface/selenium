use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::builtins::BUILTIN_NAMES;
use crate::config::{AbbrMap, AliasMap};
use crate::path_cache::PathCache;

/// Result of a context-aware Tab completion request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// Byte index in the input buffer where the completed token starts.
    pub replace_start: usize,
    /// Longest common prefix across all candidates.
    pub common_prefix: String,
    /// All matching candidates (sorted, deduplicated).
    pub candidates: Vec<String>,
}

/// Computes context-aware completions for `input` at UTF-8 byte position `cursor`.
pub fn complete(
    input: &str,
    cursor: usize,
    path_cache: &PathCache,
    aliases: &AliasMap,
    abbrs: &AbbrMap,
) -> Option<Completion> {
    let before = &input[..cursor];
    let replace_start = find_token_start(before);
    let token = &before[replace_start..];
    let prefix_before_token = before[..replace_start].trim_end();

    let is_cmd_pos = prefix_before_token.is_empty()
        || prefix_before_token.ends_with('|')
        || prefix_before_token.ends_with("&&")
        || prefix_before_token.ends_with("||")
        || prefix_before_token.ends_with(';');

    let mut candidates = Vec::new();

    if is_cmd_pos {
        if token.is_empty() {
            // Never dump the entire `$PATH` (thousands of binaries) on an empty prefix.
            return None;
        } else if token.contains('/') || token.starts_with('.') || token.starts_with('~') {
            complete_paths(token, &mut candidates);
        } else {
            for &b in BUILTIN_NAMES {
                if b.starts_with(token) {
                    candidates.push(b.to_string());
                }
            }
            for (name, _) in aliases.sorted_entries() {
                if name.starts_with(token) {
                    candidates.push(name.to_string());
                }
            }
            for (name, _) in abbrs.sorted_entries() {
                if name.starts_with(token) {
                    candidates.push(name.to_string());
                }
            }
            path_cache.commands_with_prefix(token, &mut candidates);
        }
    } else if let Some(var_prefix) = token.strip_prefix('$') {
        complete_env_vars(var_prefix, &mut candidates);
    } else if is_git_branch_context(prefix_before_token)
        && !token.starts_with('-')
        && !token.starts_with("./")
        && !token.starts_with("../")
        && !token.starts_with('/')
        && !token.starts_with("~/")
    {
        complete_git_branches(token, &mut candidates);
        if candidates.is_empty() {
            complete_paths(token, &mut candidates);
        }
    } else {
        complete_paths(token, &mut candidates);
    }

    if candidates.is_empty() {
        return None;
    }

    candidates.sort();
    candidates.dedup();

    let common_prefix = longest_common_prefix(&candidates);

    Some(Completion {
        replace_start,
        common_prefix,
        candidates,
    })
}

fn find_token_start(before: &str) -> usize {
    let bytes = before.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        let prev = prev_char_idx(before, i);
        let ch = before[prev..i].chars().next().unwrap();
        if ch.is_whitespace() || matches!(ch, '|' | '&' | ';' | '<' | '>') {
            // If this separator is backslash-escaped (odd number of preceding `\`),
            // it is part of the current token, not a delimiter.
            let mut backslashes = 0;
            let mut j = prev;
            while j > 0 && bytes[j - 1] == b'\\' {
                backslashes += 1;
                j -= 1;
            }
            if backslashes % 2 == 0 {
                return i;
            }
        }
        i = prev;
    }
    0
}

fn prev_char_idx(s: &str, idx: usize) -> usize {
    let mut i = idx.saturating_sub(1);
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Unescapes `\x` sequences in a typed path token so filesystem lookup matches real names.
fn unescape_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Escapes shell-special characters in a completed filesystem path so it stays a single argument.
pub fn escape_path_for_shell(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 4);
    for ch in path.chars() {
        if matches!(
            ch,
            ' ' | '\t'
                | '\''
                | '"'
                | '\\'
                | '|'
                | '&'
                | ';'
                | '<'
                | '>'
                | '('
                | ')'
                | '$'
                | '*'
                | '?'
                | '['
                | ']'
                | '#'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn is_git_branch_context(prefix_before_token: &str) -> bool {
    let segment = prefix_before_token
        .rsplit(['|', ';'])
        .next()
        .unwrap_or(prefix_before_token);
    let segment = segment.rsplit("&&").next().unwrap_or(segment);
    let mut parts = segment.split_whitespace();
    matches!(
        (parts.next(), parts.next()),
        (
            Some("git"),
            Some("checkout" | "switch" | "merge" | "branch" | "rebase")
        )
    )
}

fn complete_env_vars(prefix: &str, out: &mut Vec<String>) {
    for (key, _) in env::vars() {
        if key.starts_with(prefix) {
            out.push(format!("${key}"));
        }
    }
}

fn complete_paths(token: &str, out: &mut Vec<String>) {
    let unescaped = unescape_token(token);
    let (expanded_prefix, display_prefix) = if let Some(rest) = unescaped.strip_prefix("~/") {
        if let Some(home) = env::var_os("HOME") {
            let mut p = PathBuf::from(home);
            p.push(rest);
            (p.to_string_lossy().into_owned(), "~/")
        } else {
            (unescaped.clone(), "")
        }
    } else {
        (unescaped.clone(), "")
    };

    let (dir_str, file_prefix) = match expanded_prefix.rfind('/') {
        Some(pos) => (&expanded_prefix[..=pos], &expanded_prefix[pos + 1..]),
        None => ("", expanded_prefix.as_str()),
    };

    let search_dir = if dir_str.is_empty() {
        Path::new(".")
    } else {
        Path::new(dir_str)
    };

    let Ok(read_dir) = fs::read_dir(search_dir) else {
        return;
    };

    let show_hidden = file_prefix.starts_with('.');
    let display_dir = if !display_prefix.is_empty() {
        match unescaped.rfind('/') {
            Some(pos) => &unescaped[..=pos],
            None => display_prefix,
        }
    } else {
        dir_str
    };

    for entry in read_dir.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        if !name.starts_with(file_prefix) {
            continue;
        }

        let is_dir = entry.path().is_dir();
        let mut raw = String::with_capacity(display_dir.len() + name.len() + 1);
        raw.push_str(display_dir);
        raw.push_str(&name);
        if is_dir {
            raw.push('/');
        }
        out.push(escape_path_for_shell(&raw));
    }
}

fn complete_git_branches(prefix: &str, out: &mut Vec<String>) {
    let Ok(cwd) = env::current_dir() else {
        return;
    };
    let Some(git_dir) = locate_git_dir(&cwd) else {
        return;
    };
    collect_git_branches_from_dir(&git_dir, prefix, out);
}

fn collect_git_branches_from_dir(git_dir: &Path, prefix: &str, out: &mut Vec<String>) {
    let heads_dir = git_dir.join("refs").join("heads");
    collect_refs_recursive(&heads_dir, "", prefix, out);

    // Also inspect `packed-refs` if present.
    if let Ok(packed) = fs::read_to_string(git_dir.join("packed-refs")) {
        for line in packed.lines() {
            if line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((_, ref_name)) = line.split_once(' ')
                && let Some(branch) = ref_name.strip_prefix("refs/heads/")
                && branch.starts_with(prefix)
            {
                out.push(branch.to_string());
            }
        }
    }
}

fn locate_git_dir(cwd: &Path) -> Option<PathBuf> {
    for dir in cwd.ancestors() {
        let candidate = dir.join(".git");
        let Ok(meta) = fs::metadata(&candidate) else {
            continue;
        };
        if meta.is_dir() {
            return Some(candidate);
        }
        if meta.is_file() {
            let content = fs::read_to_string(&candidate).ok()?;
            let raw = content
                .lines()
                .next()?
                .trim()
                .strip_prefix("gitdir:")?
                .trim();
            let p = Path::new(raw);
            return Some(if p.is_absolute() {
                p.to_path_buf()
            } else {
                dir.join(p)
            });
        }
    }
    None
}

fn collect_refs_recursive(dir: &Path, rel: &str, prefix: &str, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let full_rel = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let path = entry.path();
        if path.is_dir() {
            collect_refs_recursive(&path, &full_rel, prefix, out);
        } else if full_rel.starts_with(prefix) {
            out.push(full_rel);
        }
    }
}

fn longest_common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix_len = first.len();
    for item in &items[1..] {
        let mut common = 0;
        for (a, b) in first.chars().zip(item.chars()) {
            if a == b {
                common += a.len_utf8();
            } else {
                break;
            }
        }
        prefix_len = prefix_len.min(common);
    }
    first[..prefix_len].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_builtins_in_command_position_and_after_pipe() {
        let cache = PathCache::default();
        let aliases = AliasMap::default();
        let abbrs = AbbrMap::default();
        let comp = complete("ex", 2, &cache, &aliases, &abbrs).expect("should complete");
        assert_eq!(comp.replace_start, 0);
        assert!(comp.candidates.contains(&"exit".to_string()));
        assert!(comp.candidates.contains(&"export".to_string()));
        assert_eq!(comp.common_prefix, "ex");

        let pipe_comp = complete("ls | ex", 7, &cache, &aliases, &abbrs).expect("after pipe");
        assert_eq!(pipe_comp.replace_start, 5);
        assert!(pipe_comp.candidates.contains(&"exit".to_string()));
    }

    #[test]
    fn completes_env_variables_in_argument_position() {
        let cache = PathCache::default();
        let aliases = AliasMap::default();
        let abbrs = AbbrMap::default();
        let comp =
            complete("echo $PA", 8, &cache, &aliases, &abbrs).expect("should complete $PATH");
        assert_eq!(comp.replace_start, 5);
        assert!(comp.candidates.contains(&"$PATH".to_string()));
    }

    #[test]
    fn does_not_dump_path_on_empty_command_prefix() {
        let cache = PathCache::default();
        let aliases = AliasMap::default();
        let abbrs = AbbrMap::default();
        assert_eq!(complete("", 0, &cache, &aliases, &abbrs), None);
        assert_eq!(complete("   ", 3, &cache, &aliases, &abbrs), None);
        assert_eq!(complete("ls && ", 6, &cache, &aliases, &abbrs), None);
    }

    #[test]
    fn collects_loose_and_packed_branches_including_slashes() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock before unix epoch")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("selenium_git_comp_{}_{nanos}", std::process::id()));
        fs::create_dir_all(dir.join(".git/refs/heads/feature")).unwrap();
        fs::create_dir_all(dir.join("sub/nested")).unwrap();
        fs::write(
            dir.join(".git/refs/heads/feature/login-ui"),
            "1111111111111111111111111111111111111111\n",
        )
        .unwrap();
        fs::write(
            dir.join(".git/packed-refs"),
            "# pack-refs with: peeled fully-peeled sorted\n\
             2222222222222222222222222222222222222222 refs/heads/release/v1.0\n\
             3333333333333333333333333333333333333333 refs/tags/v0.1\n",
        )
        .unwrap();

        let git_dir = locate_git_dir(&dir.join("sub/nested")).expect("locate .git");
        let mut branches = Vec::new();
        collect_git_branches_from_dir(&git_dir, "", &mut branches);
        branches.sort();
        branches.dedup();
        assert_eq!(
            branches,
            vec!["feature/login-ui".to_string(), "release/v1.0".to_string()]
        );

        let mut slash_filtered = Vec::new();
        collect_git_branches_from_dir(&git_dir, "feature/", &mut slash_filtered);
        assert_eq!(slash_filtered, vec!["feature/login-ui".to_string()]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn escapes_spaces_and_special_chars_in_paths() {
        assert_eq!(escape_path_for_shell("my file.txt"), r"my\ file.txt");
        assert_eq!(
            escape_path_for_shell("dir with space/"),
            r"dir\ with\ space/"
        );
        assert_eq!(unescape_token(r"my\ file"), "my file");
    }
}
