use std::iter::Peekable;
use std::str::Chars;

use crate::error::ShellError;

/// One quoting-aware fragment of a shell word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WordPart {
    /// Unquoted text: subject to tilde, `$VAR` and glob expansion.
    Bare(String),
    /// Double-quoted text: subject to `$VAR` expansion only.
    Double(String),
    /// Single-quoted or backslash-escaped text: taken literally.
    Literal(String),
    /// Command substitution `$(...)`. `quoted` is true when inside `"..."`.
    CmdSub { script: String, quoted: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartKind {
    Bare,
    Double,
    Literal,
}

/// A shell word that remembers which characters were quoted, so expansion can
/// run later (at execution time) with correct quoting semantics.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Word {
    pub parts: Vec<WordPart>,
}

impl Word {
    fn last_kind(&self) -> Option<PartKind> {
        match self.parts.last()? {
            WordPart::Bare(_) => Some(PartKind::Bare),
            WordPart::Double(_) => Some(PartKind::Double),
            WordPart::Literal(_) => Some(PartKind::Literal),
            WordPart::CmdSub { .. } => None,
        }
    }

    fn open(&mut self, kind: PartKind) {
        if self.last_kind() != Some(kind) {
            self.parts.push(match kind {
                PartKind::Bare => WordPart::Bare(String::new()),
                PartKind::Double => WordPart::Double(String::new()),
                PartKind::Literal => WordPart::Literal(String::new()),
            });
        }
    }

    fn push(&mut self, kind: PartKind, ch: char) {
        self.open(kind);
        if let Some(WordPart::Bare(s) | WordPart::Double(s) | WordPart::Literal(s)) =
            self.parts.last_mut()
        {
            s.push(ch);
        }
    }

    /// Concatenated text of all parts without any expansion.
    pub fn plain(&self) -> String {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                WordPart::Bare(s) | WordPart::Double(s) | WordPart::Literal(s) => out.push_str(s),
                WordPart::CmdSub { script, .. } => {
                    out.push_str("$(");
                    out.push_str(script);
                    out.push(')');
                }
            }
        }
        out
    }

    /// True if this word consists solely of a single `Bare` fragment (no quotes/escapes).
    pub fn as_bare(&self) -> Option<&str> {
        match self.parts.as_slice() {
            [WordPart::Bare(s)] => Some(s.as_str()),
            _ => None,
        }
    }
}

impl From<&str> for Word {
    fn from(s: &str) -> Self {
        Self {
            parts: vec![WordPart::Bare(s.to_string())],
        }
    }
}

impl From<String> for Word {
    fn from(s: String) -> Self {
        Self {
            parts: vec![WordPart::Bare(s)],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Word(Word),
    Pipe,
    AndIf,
    OrIf,
    Semicolon,
    /// `&` (background job).
    Background,
    /// `<`
    RedirectIn,
    /// `<<<` (here-string).
    HereString,
    /// `>` / `1>`
    RedirectOut,
    /// `>>` / `1>>`
    RedirectAppend,
    /// `2>`
    RedirectErr,
    /// `2>>`
    RedirectErrAppend,
    /// `&>`
    RedirectBoth,
    /// `&>>`
    RedirectBothAppend,
    /// `2>&1`
    ErrToOut,
    /// `>&2` / `1>&2`
    OutToErr,
}

/// Tokenizes a shell command line into quoting-aware words and operators.
pub fn tokenize(input: &str) -> Result<Vec<Token>, ShellError> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    let mut word = Word::default();
    let mut in_word = false;

    fn flush(tokens: &mut Vec<Token>, word: &mut Word, in_word: &mut bool) {
        if *in_word {
            tokens.push(Token::Word(std::mem::take(word)));
            *in_word = false;
        }
    }

    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' | '\r' | '\n' => flush(&mut tokens, &mut word, &mut in_word),
            '#' if !in_word => break,
            '|' => {
                flush(&mut tokens, &mut word, &mut in_word);
                if chars.peek() == Some(&'|') {
                    chars.next();
                    tokens.push(Token::OrIf);
                } else {
                    tokens.push(Token::Pipe);
                }
            }
            '&' => {
                flush(&mut tokens, &mut word, &mut in_word);
                match chars.peek() {
                    Some('&') => {
                        chars.next();
                        tokens.push(Token::AndIf);
                    }
                    Some('>') => {
                        chars.next();
                        if chars.peek() == Some(&'>') {
                            chars.next();
                            tokens.push(Token::RedirectBothAppend);
                        } else {
                            tokens.push(Token::RedirectBoth);
                        }
                    }
                    _ => tokens.push(Token::Background),
                }
            }
            ';' => {
                flush(&mut tokens, &mut word, &mut in_word);
                tokens.push(Token::Semicolon);
            }
            '<' => {
                flush(&mut tokens, &mut word, &mut in_word);
                if chars.peek() == Some(&'<') {
                    chars.next();
                    if chars.peek() == Some(&'<') {
                        chars.next();
                        tokens.push(Token::HereString);
                    } else {
                        return Err(ShellError::Syntax(
                            "heredoc (`<<`) is not supported yet; use here-string (`<<<`)"
                                .to_string(),
                        ));
                    }
                } else {
                    tokens.push(Token::RedirectIn);
                }
            }
            '>' => {
                flush(&mut tokens, &mut word, &mut in_word);
                tokens.push(lex_out_redirect(&mut chars, 1)?);
            }
            '1' | '2' if !in_word && chars.peek() == Some(&'>') => {
                chars.next();
                let fd = if ch == '1' { 1 } else { 2 };
                tokens.push(lex_out_redirect(&mut chars, fd)?);
            }
            '$' if chars.peek() == Some(&'(') => {
                chars.next();
                in_word = true;
                let script = lex_command_sub(&mut chars)?;
                word.parts.push(WordPart::CmdSub {
                    script,
                    quoted: false,
                });
            }
            '\'' => {
                in_word = true;
                word.open(PartKind::Literal);
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '\'' {
                        closed = true;
                        break;
                    }
                    word.push(PartKind::Literal, c);
                }
                if !closed {
                    return Err(ShellError::Syntax("unterminated single quote".to_string()));
                }
            }
            '"' => {
                in_word = true;
                word.open(PartKind::Double);
                let mut closed = false;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '$' if chars.peek() == Some(&'(') => {
                            chars.next();
                            let script = lex_command_sub(&mut chars)?;
                            word.parts.push(WordPart::CmdSub {
                                script,
                                quoted: true,
                            });
                        }
                        '\\' => match chars.peek().copied() {
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => {
                                chars.next();
                                word.push(PartKind::Literal, escaped);
                            }
                            Some('\n') => {
                                chars.next();
                            }
                            Some(_) => word.push(PartKind::Double, '\\'),
                            None => {
                                return Err(ShellError::Syntax(
                                    "unterminated double quote".to_string(),
                                ));
                            }
                        },
                        other => word.push(PartKind::Double, other),
                    }
                }
                if !closed {
                    return Err(ShellError::Syntax("unterminated double quote".to_string()));
                }
            }
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(escaped) => {
                    in_word = true;
                    word.push(PartKind::Literal, escaped);
                }
                None => return Err(ShellError::Syntax("trailing backslash".to_string())),
            },
            other => {
                in_word = true;
                word.push(PartKind::Bare, other);
            }
        }
    }

    flush(&mut tokens, &mut word, &mut in_word);
    Ok(tokens)
}

/// Reads the body of `$(...)` after `$(` has been consumed, balancing nested parentheses and quotes.
fn lex_command_sub(chars: &mut Peekable<Chars<'_>>) -> Result<String, ShellError> {
    let mut script = String::new();
    let mut depth = 1usize;
    let mut in_single = false;
    let mut in_double = false;

    while let Some(ch) = chars.next() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                script.push(ch);
            }
            '"' if !in_single => {
                in_double = !in_double;
                script.push(ch);
            }
            '\\' if !in_single => {
                script.push(ch);
                if let Some(next) = chars.next() {
                    script.push(next);
                }
            }
            '(' if !in_single && !in_double => {
                depth += 1;
                script.push(ch);
            }
            ')' if !in_single && !in_double => {
                depth -= 1;
                if depth == 0 {
                    return Ok(script);
                }
                script.push(ch);
            }
            other => script.push(other),
        }
    }

    Err(ShellError::Syntax(
        "unterminated command substitution `$(...)`".to_string(),
    ))
}

fn lex_out_redirect(chars: &mut Peekable<Chars<'_>>, fd: u8) -> Result<Token, ShellError> {
    match chars.peek() {
        Some('>') => {
            chars.next();
            Ok(if fd == 2 {
                Token::RedirectErrAppend
            } else {
                Token::RedirectAppend
            })
        }
        Some('&') => {
            chars.next();
            match (fd, chars.next()) {
                (2, Some('1')) => Ok(Token::ErrToOut),
                (1, Some('2')) => Ok(Token::OutToErr),
                (_, other) => Err(ShellError::Syntax(format!(
                    "unsupported file descriptor duplication `{fd}>&{}`",
                    other.map(String::from).unwrap_or_default()
                ))),
            }
        }
        _ => Ok(if fd == 2 {
            Token::RedirectErr
        } else {
            Token::RedirectOut
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(tokens: &[Token]) -> Vec<String> {
        tokens
            .iter()
            .map(|t| match t {
                Token::Word(w) => w.plain(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn tokenizes_simple_command_and_quotes() {
        let tokens = tokenize(r#"echo 'hello world' "foo \"bar\"" a'b'"c""#).unwrap();
        assert_eq!(
            render(&tokens),
            vec!["echo", "hello world", "foo \"bar\"", "abc"]
        );
    }

    #[test]
    fn records_quoting_parts_for_later_expansion() {
        let tokens = tokenize(r#"a'$b'"$c"\$d"#).unwrap();
        let Token::Word(word) = &tokens[0] else {
            panic!("expected word");
        };
        assert_eq!(
            word.parts,
            vec![
                WordPart::Bare("a".into()),
                WordPart::Literal("$b".into()),
                WordPart::Double("$c".into()),
                WordPart::Literal("$".into()),
                WordPart::Bare("d".into()),
            ]
        );
    }

    #[test]
    fn tokenizes_nested_command_substitution_and_here_string() {
        let tokens = tokenize(r#"echo "$(echo "hi )")" <<< hello"#).unwrap();
        assert_eq!(tokens.len(), 4);
        assert_eq!(tokens[2], Token::HereString);
        let Token::Word(w) = &tokens[1] else {
            panic!();
        };
        assert!(matches!(
            w.parts.as_slice(),
            [WordPart::Double(_), WordPart::CmdSub { quoted: true, .. }]
        ));
    }

    #[test]
    fn preserves_empty_quoted_words() {
        let tokens = tokenize(r#"echo "" ''"#).unwrap();
        assert_eq!(render(&tokens), vec!["echo", "", ""]);
    }

    #[test]
    fn tokenizes_pipes_and_redirections_without_spaces() {
        let tokens = tokenize("cat<in.txt|grep foo>>out.txt").unwrap();
        assert_eq!(
            render(&tokens),
            vec![
                "cat",
                "RedirectIn",
                "in.txt",
                "Pipe",
                "grep",
                "foo",
                "RedirectAppend",
                "out.txt"
            ]
        );
    }

    #[test]
    fn tokenizes_stderr_and_combined_redirections() {
        let tokens = tokenize("cmd 2> e.log 2>> e2 2>&1 >&2 1> o &> b &>> b2 a2>x").unwrap();
        assert_eq!(
            render(&tokens),
            vec![
                "cmd",
                "RedirectErr",
                "e.log",
                "RedirectErrAppend",
                "e2",
                "ErrToOut",
                "OutToErr",
                "RedirectOut",
                "o",
                "RedirectBoth",
                "b",
                "RedirectBothAppend",
                "b2",
                "a2",
                "RedirectOut",
                "x",
            ]
        );
        assert!(tokenize("cmd 2>&3").is_err());
    }

    #[test]
    fn handles_escapes_and_comments() {
        let tokens = tokenize(r#"echo hello\ world foo#bar # trailing comment"#).unwrap();
        assert_eq!(render(&tokens), vec!["echo", "hello world", "foo#bar"]);
    }

    #[test]
    fn rejects_unterminated_quotes_cmdsub_and_trailing_backslash() {
        assert!(tokenize("echo 'unclosed").is_err());
        assert!(tokenize("echo \"unclosed").is_err());
        assert!(tokenize("echo $(unclosed").is_err());
        assert!(tokenize("echo \\").is_err());
    }

    #[test]
    fn tokenizes_and_or_semicolon_and_background_operators() {
        let tokens = tokenize("mkdir -p /tmp/a && cd /tmp/a || echo fail; pwd &").unwrap();
        assert_eq!(
            render(&tokens),
            vec![
                "mkdir",
                "-p",
                "/tmp/a",
                "AndIf",
                "cd",
                "/tmp/a",
                "OrIf",
                "echo",
                "fail",
                "Semicolon",
                "pwd",
                "Background",
            ]
        );
    }
}
