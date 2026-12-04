use std::env;
use std::path::Path;

use crate::builtins::is_builtin;
use crate::config::{AbbrMap, AliasMap};
use crate::path_cache::PathCache;
use crate::theme::{
    RESET, SYN_CMD_INVALID, SYN_CMD_VALID, SYN_FLAG, SYN_OPERATOR, SYN_STRING, SYN_VAR, UNDERLINE,
};

/// Appends `line` to `out` with Material 3 TrueColor syntax highlighting:
/// - command tokens: green if valid builtin / in `$PATH` / executable path, coral-red otherwise
/// - operators (`|`, `&&`, `||`, `;`, `<`, `>`, `>>`, `2>`, `&>`, `2>&1`, `>&2`): primary lavender
/// - quoted strings `'...'` and `"..."`: warm amber (with `$VAR` highlighted inside `"..."`)
/// - unquoted `$VAR` / `${VAR}` / `$?`: sky cyan
/// - flags (`-l`, `--all`): secondary muted lavender
/// - existing filesystem paths: underlined
pub fn highlight_line(
    out: &mut String,
    line: &str,
    path_cache: &PathCache,
    aliases: &AliasMap,
    abbrs: &AbbrMap,
) {
    let mut expect_cmd = true;
    let bytes = line.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = line[i..].chars().next().unwrap();

        if ch.is_whitespace() {
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        // Chain & pipe operators.
        if let Some((op, len)) = match_chain_or_redirect(&line[i..], expect_cmd) {
            out.push_str(SYN_OPERATOR);
            out.push_str(op);
            out.push_str(RESET);
            if matches!(op, "|" | "||" | "&&" | ";") {
                expect_cmd = true;
            }
            i += len;
            continue;
        }

        // Scan one word (respecting quotes and escapes).
        let start = i;
        let mut in_single = false;
        let mut in_double = false;
        while i < bytes.len() {
            let c = line[i..].chars().next().unwrap();
            if c == '\'' && !in_double {
                in_single = !in_single;
                i += 1;
            } else if c == '"' && !in_single {
                in_double = !in_double;
                i += 1;
            } else if c == '\\' && !in_single {
                i += 1;
                if i < bytes.len() {
                    let next_c = line[i..].chars().next().unwrap();
                    i += next_c.len_utf8();
                }
            } else if !in_single
                && !in_double
                && (c.is_whitespace() || match_chain_or_redirect(&line[i..], false).is_some())
            {
                break;
            } else {
                i += c.len_utf8();
            }
        }

        let token = &line[start..i];
        if expect_cmd {
            // Inline `KEY=VAL` before command name stays highlighted as var assignment.
            if let Some(eq) = token.find('=')
                && eq > 0
                && !token.starts_with('\'')
                && !token.starts_with('"')
            {
                out.push_str(SYN_VAR);
                out.push_str(&token[..eq]);
                out.push_str(RESET);
                out.push('=');
                highlight_argument(out, &token[eq + 1..]);
                continue;
            }

            let clean = token.trim_matches(|c| c == '\'' || c == '"');
            let is_dir_autocd = Path::new(clean).is_dir();
            let valid = is_builtin(clean)
                || aliases.contains(clean)
                || abbrs.contains(clean)
                || path_cache.has_command(clean)
                || is_dir_autocd;
            if is_dir_autocd && !path_cache.has_command(clean) && !is_builtin(clean) {
                out.push_str(UNDERLINE);
            }
            out.push_str(if valid {
                SYN_CMD_VALID
            } else {
                SYN_CMD_INVALID
            });
            out.push_str(token);
            out.push_str(RESET);
            expect_cmd = false;
        } else {
            highlight_argument(out, token);
        }
    }
}

fn match_chain_or_redirect(rest: &str, at_boundary: bool) -> Option<(&str, usize)> {
    for op in [
        "||", "&&", "<<<", "&>>", "2>>", "2>&1", "1>&2", "1>>", ">>", "&>", "2>", "1>", ">&2",
    ] {
        if rest.starts_with(op) {
            return Some((op, op.len()));
        }
    }
    let first = rest.as_bytes().first().copied()?;
    match first {
        b'|' => Some(("|", 1)),
        b';' => Some((";", 1)),
        b'<' => Some(("<", 1)),
        b'>' => Some((">", 1)),
        b'&' if at_boundary => Some(("&", 1)),
        _ => None,
    }
}

fn highlight_argument(out: &mut String, token: &str) {
    if token.starts_with('-') && !token.starts_with("--=") {
        out.push_str(SYN_FLAG);
        out.push_str(token);
        out.push_str(RESET);
        return;
    }

    let is_existing_path = !token.contains('\'')
        && !token.contains('"')
        && !token.starts_with('$')
        && path_exists(token);

    if is_existing_path {
        out.push_str(UNDERLINE);
    }

    let mut chars = token.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '\'' => {
                out.push_str(SYN_STRING);
                out.push('\'');
                for (_, c) in chars.by_ref() {
                    out.push(c);
                    if c == '\'' {
                        break;
                    }
                }
                out.push_str(RESET);
                if is_existing_path {
                    out.push_str(UNDERLINE);
                }
            }
            '"' => {
                out.push_str(SYN_STRING);
                out.push('"');
                while let Some((_, c)) = chars.next() {
                    if c == '"' {
                        out.push('"');
                        break;
                    }
                    if c == '\\' {
                        out.push('\\');
                        if let Some((_, esc)) = chars.next() {
                            out.push(esc);
                        }
                    } else if c == '$' {
                        highlight_dollar_var(out, &mut chars, SYN_STRING);
                    } else {
                        out.push(c);
                    }
                }
                out.push_str(RESET);
                if is_existing_path {
                    out.push_str(UNDERLINE);
                }
            }
            '$' => {
                highlight_dollar_var(out, &mut chars, "");
                if is_existing_path {
                    out.push_str(UNDERLINE);
                }
            }
            '\\' => {
                out.push('\\');
                if let Some((_, esc)) = chars.next() {
                    out.push(esc);
                }
            }
            _ => {
                let _ = idx;
                out.push(ch);
            }
        }
    }

    if is_existing_path {
        out.push_str(RESET);
    }
}

fn highlight_dollar_var(
    out: &mut String,
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
    restore_color: &str,
) {
    out.push_str(SYN_VAR);
    out.push('$');
    match chars.peek().copied() {
        Some((_, '{')) => {
            chars.next();
            out.push('{');
            for (_, c) in chars.by_ref() {
                out.push(c);
                if c == '}' {
                    break;
                }
            }
        }
        Some((_, c)) if matches!(c, '?' | '$' | '0'..='9') => {
            chars.next();
            out.push(c);
        }
        Some((_, c)) if c == '_' || c.is_ascii_alphabetic() => {
            while let Some(&(_, nc)) = chars.peek() {
                if nc == '_' || nc.is_ascii_alphanumeric() {
                    out.push(nc);
                    chars.next();
                } else {
                    break;
                }
            }
        }
        _ => {}
    }
    out.push_str(RESET);
    if !restore_color.is_empty() {
        out.push_str(restore_color);
    }
}

fn path_exists(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if token == "~" {
        return env::var_os("HOME").is_some();
    }
    if let Some(rest) = token.strip_prefix("~/") {
        return env::var_os("HOME").is_some_and(|h| Path::new(&h).join(rest).exists());
    }
    if token.contains('\\') {
        let unescaped: String = {
            let mut s = String::with_capacity(token.len());
            let mut chs = token.chars();
            while let Some(c) = chs.next() {
                if c == '\\' {
                    if let Some(n) = chs.next() {
                        s.push(n);
                    }
                } else {
                    s.push(c);
                }
            }
            s
        };
        return Path::new(&unescaped).exists();
    }
    Path::new(token).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_commands_operators_flags_strings_and_vars() {
        let cache = PathCache::default();
        let aliases = AliasMap::default();
        let abbrs = AbbrMap::default();
        let mut out = String::new();
        highlight_line(
            &mut out,
            "cd --help && nope \"hi $HOME\"",
            &cache,
            &aliases,
            &abbrs,
        );
        assert!(out.contains(&format!("{SYN_CMD_VALID}cd{RESET}")));
        assert!(out.contains(&format!("{SYN_FLAG}--help{RESET}")));
        assert!(out.contains(&format!("{SYN_OPERATOR}&&{RESET}")));
        assert!(out.contains(&format!("{SYN_CMD_INVALID}nope{RESET}")));
        assert!(out.contains(&format!(
            "{SYN_STRING}\"hi {SYN_VAR}$HOME{RESET}{SYN_STRING}\"{RESET}"
        )));
    }
}
