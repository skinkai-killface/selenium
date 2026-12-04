use crate::config::is_valid_identifier;
use crate::error::ShellError;
use crate::lexer::{Token, Word, WordPart, tokenize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectKind {
    /// `< file`
    Input,
    /// `<<< word`
    HereString,
    /// `> file`
    Output,
    /// `>> file`
    Append,
    /// `2> file`
    ErrOutput,
    /// `2>> file`
    ErrAppend,
    /// `&> file`
    BothOutput,
    /// `&>> file`
    BothAppend,
    /// `2>&1`
    ErrToOut,
    /// `>&2`
    OutToErr,
}

impl RedirectKind {
    /// Whether this redirection takes an operand word (file path or here-string value).
    pub fn takes_target(self) -> bool {
        !matches!(self, RedirectKind::ErrToOut | RedirectKind::OutToErr)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub kind: RedirectKind,
    pub target: Option<Word>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// Leading `NAME=VALUE` environment overrides before the command name.
    pub env_overrides: Vec<(String, Word)>,
    pub args: Vec<Word>,
    pub redirects: Vec<Redirect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub commands: Vec<CommandSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainOp {
    And,
    Or,
    Seq,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainItem {
    pub op: Option<ChainOp>,
    pub pipeline: Pipeline,
    pub background: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub items: Vec<ChainItem>,
}

/// Parses an input line into an optional `Program` (one or more chained pipelines).
pub fn parse_line(input: &str) -> Result<Option<Program>, ShellError> {
    let tokens = tokenize(input)?;
    parse_tokens(&tokens)
}

fn redirect_kind(token: &Token) -> Option<RedirectKind> {
    Some(match token {
        Token::RedirectIn => RedirectKind::Input,
        Token::HereString => RedirectKind::HereString,
        Token::RedirectOut => RedirectKind::Output,
        Token::RedirectAppend => RedirectKind::Append,
        Token::RedirectErr => RedirectKind::ErrOutput,
        Token::RedirectErrAppend => RedirectKind::ErrAppend,
        Token::RedirectBoth => RedirectKind::BothOutput,
        Token::RedirectBothAppend => RedirectKind::BothAppend,
        Token::ErrToOut => RedirectKind::ErrToOut,
        Token::OutToErr => RedirectKind::OutToErr,
        _ => return None,
    })
}

fn operator_text(token: &Token) -> &'static str {
    match token {
        Token::Pipe => "|",
        Token::AndIf => "&&",
        Token::OrIf => "||",
        Token::Semicolon => ";",
        Token::Background => "&",
        _ => "?",
    }
}

/// Checks if a `Word` in command-prefix position is a `NAME=VALUE` assignment,
/// returning `(NAME, VALUE_WORD)`.
fn split_env_assignment(word: &Word) -> Option<(String, Word)> {
    let first = word.parts.first()?;
    let bare = match first {
        WordPart::Bare(s) => s.as_str(),
        _ => return None,
    };
    let eq_pos = bare.find('=')?;
    let name = &bare[..eq_pos];
    if !is_valid_identifier(name) {
        return None;
    }

    let mut value_parts = Vec::with_capacity(word.parts.len());
    let rest_first = &bare[eq_pos + 1..];
    if !rest_first.is_empty() || word.parts.len() == 1 {
        value_parts.push(WordPart::Bare(rest_first.to_string()));
    }
    value_parts.extend(word.parts[1..].iter().cloned());

    Some((name.to_string(), Word { parts: value_parts }))
}

pub fn parse_tokens(tokens: &[Token]) -> Result<Option<Program>, ShellError> {
    if tokens.is_empty() {
        return Ok(None);
    }

    let mut items = Vec::new();
    let mut pending_op: Option<ChainOp> = None;

    let mut commands = Vec::new();
    let mut current_env: Vec<(String, Word)> = Vec::new();
    let mut current_args: Vec<Word> = Vec::new();
    let mut current_redirects = Vec::new();

    let flush_cmd = |commands: &mut Vec<CommandSpec>,
                     env: &mut Vec<(String, Word)>,
                     args: &mut Vec<Word>,
                     redirects: &mut Vec<Redirect>| {
        commands.push(CommandSpec {
            env_overrides: std::mem::take(env),
            args: std::mem::take(args),
            redirects: std::mem::take(redirects),
        });
    };

    let has_content = |env: &[(String, Word)], args: &[Word]| !env.is_empty() || !args.is_empty();

    let mut iter = tokens.iter().peekable();
    while let Some(token) = iter.next() {
        if let Some(kind) = redirect_kind(token) {
            let target = if kind.takes_target() {
                match iter.next() {
                    Some(Token::Word(target)) => Some(target.clone()),
                    _ => {
                        return Err(ShellError::Syntax(
                            "expected operand after redirection".to_string(),
                        ));
                    }
                }
            } else {
                None
            };
            current_redirects.push(Redirect { kind, target });
            continue;
        }

        match token {
            Token::Word(word) => {
                if current_args.is_empty()
                    && let Some((name, val)) = split_env_assignment(word)
                {
                    current_env.push((name, val));
                    continue;
                }
                current_args.push(word.clone());
            }
            Token::Pipe => {
                if !has_content(&current_env, &current_args) {
                    return Err(ShellError::Syntax(
                        "unexpected `|` without preceding command".to_string(),
                    ));
                }
                flush_cmd(
                    &mut commands,
                    &mut current_env,
                    &mut current_args,
                    &mut current_redirects,
                );
                if iter.peek().is_none() {
                    return Err(ShellError::Syntax(
                        "unexpected trailing `|` without following command".to_string(),
                    ));
                }
            }
            Token::AndIf | Token::OrIf | Token::Semicolon | Token::Background => {
                let op_text = operator_text(token);
                if !has_content(&current_env, &current_args) {
                    return Err(ShellError::Syntax(format!(
                        "unexpected `{op_text}` without preceding command"
                    )));
                }
                flush_cmd(
                    &mut commands,
                    &mut current_env,
                    &mut current_args,
                    &mut current_redirects,
                );

                let is_bg = matches!(token, Token::Background);
                items.push(ChainItem {
                    op: pending_op,
                    pipeline: Pipeline {
                        commands: std::mem::take(&mut commands),
                    },
                    background: is_bg,
                });

                let next_op = match token {
                    Token::AndIf => ChainOp::And,
                    Token::OrIf => ChainOp::Or,
                    Token::Semicolon | Token::Background => ChainOp::Seq,
                    _ => unreachable!(),
                };
                pending_op = Some(next_op);

                if iter.peek().is_none() {
                    if matches!(token, Token::Semicolon | Token::Background) {
                        return Ok(Some(Program { items }));
                    }
                    return Err(ShellError::Syntax(format!(
                        "unexpected trailing `{op_text}` without following command"
                    )));
                }
            }
            _ => unreachable!("redirections handled above"),
        }
    }

    if !has_content(&current_env, &current_args) {
        return Err(ShellError::Syntax("expected command name".to_string()));
    }

    flush_cmd(
        &mut commands,
        &mut current_env,
        &mut current_args,
        &mut current_redirects,
    );
    items.push(ChainItem {
        op: pending_op,
        pipeline: Pipeline { commands },
        background: false,
    });

    Ok(Some(Program { items }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_args(cmd: &CommandSpec) -> Vec<String> {
        cmd.args.iter().map(Word::plain).collect()
    }

    #[test]
    fn parses_empty_and_comment_lines_as_none() {
        assert_eq!(parse_line("   \t  ").unwrap(), None);
        assert_eq!(parse_line("# just a comment").unwrap(), None);
    }

    #[test]
    fn parses_background_here_string_and_inline_env() {
        let program = parse_line("FOO=1 BAR='two' printenv FOO & cat <<< 'hi'")
            .unwrap()
            .unwrap();
        assert_eq!(program.items.len(), 2);
        assert!(program.items[0].background);
        assert!(!program.items[1].background);

        let cmd0 = &program.items[0].pipeline.commands[0];
        assert_eq!(cmd0.env_overrides.len(), 2);
        assert_eq!(cmd0.env_overrides[0].0, "FOO");
        assert_eq!(cmd0.env_overrides[1].0, "BAR");
        assert_eq!(plain_args(cmd0), vec!["printenv", "FOO"]);

        let cmd1 = &program.items[1].pipeline.commands[0];
        assert_eq!(cmd1.redirects[0].kind, RedirectKind::HereString);
    }

    #[test]
    fn rejects_invalid_pipes_and_redirects() {
        assert!(parse_line("| ls").is_err());
        assert!(parse_line("ls |").is_err());
        assert!(parse_line("&& ls").is_err());
        assert!(parse_line("ls &&").is_err());
        assert!(parse_line("ls ||").is_err());
        assert!(parse_line("ls ; ; pwd").is_err());
        assert!(parse_line("echo hi >").is_err());
        assert!(parse_line("echo hi <<<").is_err());
        assert!(parse_line("> out.txt").is_err());
    }
}
