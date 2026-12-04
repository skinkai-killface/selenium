//! Word expansion: tilde (`~`), parameters (`$VAR`, `${VAR}`, `$?`, `$$`, `$0`),
//! command substitution (`$(...)`), and globs (`*`, `?`, `[...]`, `**`).

use std::env;
use std::ffi::{CStr, CString};
use std::fs;
use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::str::Chars;

use crate::config::is_valid_identifier;
use crate::error::ShellError;
use crate::lexer::{Word, WordPart};

pub type CmdSubEval<'a> = &'a mut dyn FnMut(&str) -> Result<String, ShellError>;

/// Expands `word` into zero or more arguments, using `eval_sub` for `$(...)`.
pub fn expand_word_with(
    word: &Word,
    last_status: i32,
    out: &mut Vec<String>,
    eval_sub: CmdSubEval<'_>,
) -> Result<(), ShellError> {
    let mut text = String::new();
    let mut pattern = String::new();
    let mut has_glob = false;
    let mut has_globstar = false;
    let mut quoted = false;

    for (idx, part) in word.parts.iter().enumerate() {
        match part {
            WordPart::Bare(s) => {
                let mut rest = s.as_str();
                if idx == 0
                    && rest.starts_with('~')
                    && (rest.len() == 1 || rest[1..].starts_with('/'))
                    && let Some(home) = env::var_os("HOME")
                {
                    let home = home.to_string_lossy();
                    text.push_str(&home);
                    push_glob_escaped(&mut pattern, &home);
                    rest = &rest[1..];
                }
                if rest.contains("**") {
                    has_globstar = true;
                }
                let mut chars = rest.chars().peekable();
                while let Some(ch) = chars.next() {
                    match ch {
                        '$' => {
                            let value = expand_parameter(&mut chars, last_status)?;
                            text.push_str(&value);
                            push_glob_escaped(&mut pattern, &value);
                        }
                        '*' | '?' | '[' => {
                            has_glob = true;
                            text.push(ch);
                            pattern.push(ch);
                        }
                        _ => {
                            text.push(ch);
                            push_glob_escaped_char(&mut pattern, ch);
                        }
                    }
                }
            }
            WordPart::Double(s) => {
                quoted = true;
                let mut chars = s.chars().peekable();
                while let Some(ch) = chars.next() {
                    if ch == '$' {
                        let value = expand_parameter(&mut chars, last_status)?;
                        text.push_str(&value);
                        push_glob_escaped(&mut pattern, &value);
                    } else {
                        text.push(ch);
                        push_glob_escaped_char(&mut pattern, ch);
                    }
                }
            }
            WordPart::Literal(s) => {
                quoted = true;
                text.push_str(s);
                push_glob_escaped(&mut pattern, s);
            }
            WordPart::CmdSub { script, quoted: q } => {
                if *q {
                    quoted = true;
                }
                let value = eval_sub(script)?;
                text.push_str(&value);
                push_glob_escaped(&mut pattern, &value);
            }
        }
    }

    if has_glob {
        let matches = if has_globstar {
            glob_recursive(&pattern)
        } else {
            glob_paths(&pattern)
        };
        if !matches.is_empty() {
            out.extend(matches);
            return Ok(());
        }
    }

    if !text.is_empty() || quoted {
        out.push(text);
    }
    Ok(())
}

/// Convenience wrapper when no command substitution callback is needed.
pub fn expand_word(word: &Word, last_status: i32, out: &mut Vec<String>) -> Result<(), ShellError> {
    expand_word_with(word, last_status, out, &mut |_| {
        Err(ShellError::Exec(
            "command substitution is not available here".to_string(),
        ))
    })
}

/// Expands a word that must produce a single string (e.g. a redirection target or env value).
pub fn expand_single_with(
    word: &Word,
    last_status: i32,
    eval_sub: CmdSubEval<'_>,
) -> Result<String, ShellError> {
    let mut out = Vec::with_capacity(1);
    expand_word_with(word, last_status, &mut out, eval_sub)?;
    match out.len() {
        1 => Ok(out.remove(0)),
        0 => Ok(String::new()),
        _ => Err(ShellError::Exec(format!(
            "{}: ambiguous redirect",
            word.plain()
        ))),
    }
}

fn expand_parameter(
    chars: &mut Peekable<Chars<'_>>,
    last_status: i32,
) -> Result<String, ShellError> {
    match chars.peek().copied() {
        Some('{') => {
            chars.next();
            let mut name = String::new();
            for c in chars.by_ref() {
                if c == '}' {
                    return lookup_parameter(&name, last_status)
                        .ok_or_else(|| ShellError::Exec(format!("${{{name}}}: bad substitution")));
                }
                name.push(c);
            }
            Err(ShellError::Exec(format!(
                "${{{name}: bad substitution (missing `}}`)"
            )))
        }
        Some(c @ ('?' | '$' | '0'..='9')) => {
            chars.next();
            Ok(lookup_parameter(&c.to_string(), last_status).unwrap_or_default())
        }
        Some(c) if c == '_' || c.is_ascii_alphabetic() => {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if c == '_' || c.is_ascii_alphanumeric() {
                    name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            Ok(lookup_parameter(&name, last_status).unwrap_or_default())
        }
        _ => Ok("$".to_string()),
    }
}

fn lookup_parameter(name: &str, last_status: i32) -> Option<String> {
    match name {
        "?" => Some(last_status.to_string()),
        "$" => Some(std::process::id().to_string()),
        "0" => Some("selenium".to_string()),
        n if n.len() == 1 && n.as_bytes()[0].is_ascii_digit() => Some(String::new()),
        n if is_valid_identifier(n) => Some(
            env::var_os(n)
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        _ => None,
    }
}

fn push_glob_escaped_char(pattern: &mut String, ch: char) {
    if matches!(ch, '*' | '?' | '[' | ']' | '\\') {
        pattern.push('\\');
    }
    pattern.push(ch);
}

fn push_glob_escaped(pattern: &mut String, s: &str) {
    for ch in s.chars() {
        push_glob_escaped_char(pattern, ch);
    }
}

fn glob_paths(pattern: &str) -> Vec<String> {
    let Ok(c_pattern) = CString::new(pattern) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    let mut g: libc::glob_t = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::glob(c_pattern.as_ptr(), 0, None, &mut g) };
    if rc == 0 {
        for i in 0..g.gl_pathc {
            let ptr = unsafe { *g.gl_pathv.add(i) };
            if !ptr.is_null() {
                let s = unsafe { CStr::from_ptr(ptr) };
                results.push(s.to_string_lossy().into_owned());
            }
        }
    }
    unsafe { libc::globfree(&mut g) };
    results
}

/// Recursive `**` globbing (e.g. `**/*.rs`, `src/**/mod.rs`).
fn glob_recursive(pattern: &str) -> Vec<String> {
    let is_abs = pattern.starts_with('/');
    let trimmed = pattern.trim_start_matches('/');
    let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Vec::new();
    }

    let start_dir = if is_abs {
        PathBuf::from("/")
    } else {
        PathBuf::from(".")
    };

    let mut results = Vec::new();
    match_segments(&start_dir, !is_abs, &segments, &mut results);
    results.sort();
    results.dedup();
    results
}

fn match_segments(dir: &Path, strip_dot: bool, segs: &[&str], out: &mut Vec<String>) {
    if segs.is_empty() {
        let rendered = if strip_dot {
            dir.strip_prefix(".").unwrap_or(dir)
        } else {
            dir
        };
        let s = rendered.to_string_lossy();
        if !s.is_empty() {
            out.push(s.into_owned());
        }
        return;
    }

    let head = segs[0];
    let tail = &segs[1..];

    if head == "**" {
        // 0-directory match: try matching `tail` in the current directory.
        match_segments(dir, strip_dot, tail, out);

        // 1+-directory match: recurse into non-hidden subdirectories.
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                match_segments(&path, strip_dot, segs, out);
            }
        }
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let show_hidden = head.starts_with('.');
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        if glob_segment_matches(head, &name) {
            let path = entry.path();
            if tail.is_empty() {
                let rendered = if strip_dot {
                    path.strip_prefix(".").unwrap_or(&path)
                } else {
                    &path
                };
                out.push(rendered.to_string_lossy().into_owned());
            } else if path.is_dir() {
                match_segments(&path, strip_dot, tail, out);
            }
        }
    }
}

fn glob_segment_matches(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_chars(&p, &t)
}

fn glob_match_chars(p: &[char], t: &[char]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    match p[0] {
        '\\' if p.len() >= 2 => !t.is_empty() && p[1] == t[0] && glob_match_chars(&p[2..], &t[1..]),
        '*' => {
            for i in 0..=t.len() {
                if glob_match_chars(&p[1..], &t[i..]) {
                    return true;
                }
            }
            false
        }
        '?' => !t.is_empty() && glob_match_chars(&p[1..], &t[1..]),
        '[' => {
            if t.is_empty() {
                return false;
            }
            if let Some(close) = p[1..].iter().position(|&c| c == ']') {
                let class = &p[1..1 + close];
                let ch = t[0];
                let (neg, body) = if class.first() == Some(&'!') || class.first() == Some(&'^') {
                    (true, &class[1..])
                } else {
                    (false, class)
                };
                let mut matched = false;
                let mut i = 0;
                while i < body.len() {
                    if i + 2 < body.len() && body[i + 1] == '-' {
                        if ch >= body[i] && ch <= body[i + 2] {
                            matched = true;
                        }
                        i += 3;
                    } else {
                        if body[i] == ch {
                            matched = true;
                        }
                        i += 1;
                    }
                }
                if neg {
                    matched = !matched;
                }
                matched && glob_match_chars(&p[2 + close..], &t[1..])
            } else {
                t[0] == '[' && glob_match_chars(&p[1..], &t[1..])
            }
        }
        c => !t.is_empty() && c == t[0] && glob_match_chars(&p[1..], &t[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::{Token, tokenize};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn expand_line(line: &str, last_status: i32) -> Vec<String> {
        let mut out = Vec::new();
        for token in tokenize(line).unwrap() {
            if let Token::Word(w) = token {
                expand_word(&w, last_status, &mut out).unwrap();
            }
        }
        out
    }

    fn home() -> String {
        env::var("HOME").unwrap_or_default()
    }

    #[test]
    fn expands_parameters_respecting_quotes() {
        let h = home();
        assert_eq!(
            expand_line(r#"$HOME "${HOME}x" '$HOME' \$HOME "\$HOME" $?"#, 42),
            vec![
                h.clone(),
                format!("{h}x"),
                "$HOME".into(),
                "$HOME".into(),
                "$HOME".into(),
                "42".into()
            ]
        );
    }

    #[test]
    fn handles_lone_dollar_unset_and_empty_words() {
        let out = expand_line(
            r#"a$ $ $SELENIUM_SURELY_UNSET_VAR "" "$SELENIUM_SURELY_UNSET_VAR" b"#,
            0,
        );
        assert_eq!(out, vec!["a$", "$", "", "", "b"]);
    }

    #[test]
    fn expands_tilde_only_when_unquoted_and_leading() {
        let h = home();
        assert_eq!(
            expand_line(r#"~ ~/src a~ "~" '~/x' ~user"#, 0),
            vec![
                h.clone(),
                format!("{h}/src"),
                "a~".into(),
                "~".into(),
                "~/x".into(),
                "~user".into()
            ]
        );
    }

    #[test]
    fn reports_bad_substitution() {
        let tokens = tokenize("${A B}").unwrap();
        let Token::Word(w) = &tokens[0] else { panic!() };
        assert!(expand_word(w, 0, &mut Vec::new()).is_err());

        let tokens = tokenize("${UNCLOSED").unwrap();
        let Token::Word(w) = &tokens[0] else { panic!() };
        assert!(expand_word(w, 0, &mut Vec::new()).is_err());
    }

    #[test]
    fn globs_unquoted_patterns_sorted_and_keeps_literal_on_no_match() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("selenium_glob_{}_{nanos}", std::process::id()));
        fs::create_dir_all(dir.join("sub/deep")).unwrap();
        for name in ["b.txt", "a.txt", "c.rs", ".hidden.txt"] {
            fs::write(dir.join(name), "").unwrap();
        }
        fs::write(dir.join("sub/deep/d.rs"), "").unwrap();
        let d = dir.display();

        assert_eq!(
            expand_line(&format!("{d}/*.txt"), 0),
            vec![format!("{d}/a.txt"), format!("{d}/b.txt")]
        );
        assert_eq!(
            expand_line(&format!("{d}/?.rs"), 0),
            vec![format!("{d}/c.rs")]
        );
        assert_eq!(
            expand_line(&format!("{d}/**/*.rs"), 0),
            vec![format!("{d}/c.rs"), format!("{d}/sub/deep/d.rs")]
        );
        assert_eq!(
            expand_line(&format!("'{d}/*.txt'"), 0),
            vec![format!("{d}/*.txt")]
        );
        assert_eq!(
            expand_line(&format!("\"{d}\"/\\*.txt"), 0),
            vec![format!("{d}/*.txt")]
        );
        assert_eq!(
            expand_line(&format!("{d}/*.zzz"), 0),
            vec![format!("{d}/*.zzz")]
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
