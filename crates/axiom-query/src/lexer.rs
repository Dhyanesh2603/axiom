//! Zero-dependency AQL lexer with exact line/column source spans.

use crate::error::QueryError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    // Keywords (case-insensitive)
    Find,
    In,
    Overlay,
    At,
    Where,
    Filter,
    Group,
    Order,
    By,
    Asc,
    Desc,
    Limit,
    Count,
    Sum,
    Avg,
    Min,
    Max,
    Diff,
    Lineage,
    Impact,
    Timeline,
    Explain,
    Similar,
    Top,
    Kind,
    Role,
    Metric,
    Cosine,
    Euclidean,
    Reach,
    And,
    True,
    False,
    // Literals & names
    Var(String),
    RefLit(String),
    Str(String),
    Int(i64),
    Float(String),
    Ident(String),
    // Punctuation & comparison operators
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Colon,
    EqEq,
    NotEq,
    LtEq,
    GtEq,
    Lt,
    Gt,
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub line: usize,
    pub col: usize,
}

pub fn tokenize(input: &str) -> Result<Vec<Token>, QueryError> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut tokens = Vec::new();

    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
            continue;
        }
        // Line comments starting with `--`.
        if ch == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
                col += 1;
            }
            continue;
        }

        let start_line = line;
        let start_col = col;
        let kind = match ch {
            '(' => {
                i += 1;
                col += 1;
                TokenKind::LParen
            }
            ')' => {
                i += 1;
                col += 1;
                TokenKind::RParen
            }
            '[' => {
                i += 1;
                col += 1;
                TokenKind::LBracket
            }
            ']' => {
                i += 1;
                col += 1;
                TokenKind::RBracket
            }
            ',' => {
                i += 1;
                col += 1;
                TokenKind::Comma
            }
            ':' => {
                i += 1;
                col += 1;
                TokenKind::Colon
            }
            '=' => {
                if chars.get(i + 1) == Some(&'=') {
                    i += 2;
                    col += 2;
                    TokenKind::EqEq
                } else {
                    return Err(QueryError::Lex {
                        line: start_line,
                        col: start_col,
                        msg: "expected '=='".to_owned(),
                    });
                }
            }
            '!' => {
                if chars.get(i + 1) == Some(&'=') {
                    i += 2;
                    col += 2;
                    TokenKind::NotEq
                } else {
                    return Err(QueryError::Lex {
                        line: start_line,
                        col: start_col,
                        msg: "expected '!='".to_owned(),
                    });
                }
            }
            '<' => {
                if chars.get(i + 1) == Some(&'=') {
                    i += 2;
                    col += 2;
                    TokenKind::LtEq
                } else {
                    i += 1;
                    col += 1;
                    TokenKind::Lt
                }
            }
            '>' => {
                if chars.get(i + 1) == Some(&'=') {
                    i += 2;
                    col += 2;
                    TokenKind::GtEq
                } else {
                    i += 1;
                    col += 1;
                    TokenKind::Gt
                }
            }
            '?' => {
                i += 1;
                col += 1;
                let mut name = String::new();
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    name.push(chars[i]);
                    i += 1;
                    col += 1;
                }
                if name.is_empty() {
                    return Err(QueryError::Lex {
                        line: start_line,
                        col: start_col,
                        msg: "empty variable name after '?'".to_owned(),
                    });
                }
                TokenKind::Var(name)
            }
            '@' => {
                i += 1;
                col += 1;
                if chars.get(i) != Some(&'"') {
                    return Err(QueryError::Lex {
                        line: start_line,
                        col: start_col,
                        msg: "expected quoted label after '@'".to_owned(),
                    });
                }
                let s = read_string(&chars, &mut i, &mut line, &mut col, start_line, start_col)?;
                TokenKind::RefLit(s)
            }
            '"' => {
                let s = read_string(&chars, &mut i, &mut line, &mut col, start_line, start_col)?;
                TokenKind::Str(s)
            }
            '-' | '0'..='9' => {
                let mut raw = String::new();
                if ch == '-' {
                    raw.push('-');
                    i += 1;
                    col += 1;
                }
                let digits_start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    raw.push(chars[i]);
                    i += 1;
                    col += 1;
                }
                if i == digits_start {
                    return Err(QueryError::Lex {
                        line: start_line,
                        col: start_col,
                        msg: "expected digits after '-'".to_owned(),
                    });
                }
                let mut is_float = false;
                if chars.get(i) == Some(&'.')
                    && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())
                {
                    is_float = true;
                    raw.push('.');
                    i += 1;
                    col += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        raw.push(chars[i]);
                        i += 1;
                        col += 1;
                    }
                }
                if chars.get(i).is_some_and(|c| *c == 'e' || *c == 'E') {
                    is_float = true;
                    raw.push(chars[i]);
                    i += 1;
                    col += 1;
                    if chars.get(i).is_some_and(|c| *c == '+' || *c == '-') {
                        raw.push(chars[i]);
                        i += 1;
                        col += 1;
                    }
                    let exp_start = i;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        raw.push(chars[i]);
                        i += 1;
                        col += 1;
                    }
                    if i == exp_start {
                        return Err(QueryError::Lex {
                            line: start_line,
                            col: start_col,
                            msg: format!("invalid float exponent in '{raw}'"),
                        });
                    }
                }
                if is_float {
                    TokenKind::Float(raw)
                } else {
                    let parsed = raw.parse::<i64>().map_err(|e| QueryError::Lex {
                        line: start_line,
                        col: start_col,
                        msg: format!("invalid integer '{raw}': {e}"),
                    })?;
                    TokenKind::Int(parsed)
                }
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut word = String::new();
                while i < chars.len()
                    && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '-')
                {
                    word.push(chars[i]);
                    i += 1;
                    col += 1;
                }
                match word.to_ascii_uppercase().as_str() {
                    "FIND" => TokenKind::Find,
                    "IN" => TokenKind::In,
                    "OVERLAY" => TokenKind::Overlay,
                    "AT" => TokenKind::At,
                    "WHERE" => TokenKind::Where,
                    "FILTER" => TokenKind::Filter,
                    "GROUP" => TokenKind::Group,
                    "ORDER" => TokenKind::Order,
                    "BY" => TokenKind::By,
                    "ASC" => TokenKind::Asc,
                    "DESC" => TokenKind::Desc,
                    "LIMIT" => TokenKind::Limit,
                    "COUNT" => TokenKind::Count,
                    "SUM" => TokenKind::Sum,
                    "AVG" => TokenKind::Avg,
                    "MIN" => TokenKind::Min,
                    "MAX" => TokenKind::Max,
                    "DIFF" => TokenKind::Diff,
                    "LINEAGE" => TokenKind::Lineage,
                    "IMPACT" => TokenKind::Impact,
                    "TIMELINE" => TokenKind::Timeline,
                    "EXPLAIN" => TokenKind::Explain,
                    "SIMILAR" => TokenKind::Similar,
                    "TOP" => TokenKind::Top,
                    "KIND" => TokenKind::Kind,
                    "ROLE" => TokenKind::Role,
                    "METRIC" => TokenKind::Metric,
                    "COSINE" => TokenKind::Cosine,
                    "EUCLIDEAN" => TokenKind::Euclidean,
                    "REACH" => TokenKind::Reach,
                    "AND" => TokenKind::And,
                    "TRUE" => TokenKind::True,
                    "FALSE" => TokenKind::False,
                    _ => TokenKind::Ident(word),
                }
            }
            other => {
                return Err(QueryError::Lex {
                    line: start_line,
                    col: start_col,
                    msg: format!("unexpected character '{other}'"),
                });
            }
        };
        tokens.push(Token {
            kind,
            line: start_line,
            col: start_col,
        });
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        line,
        col,
    });
    Ok(tokens)
}

fn read_string(
    chars: &[char],
    i: &mut usize,
    line: &mut usize,
    col: &mut usize,
    start_line: usize,
    start_col: usize,
) -> Result<String, QueryError> {
    // Skip opening quote.
    *i += 1;
    *col += 1;
    let mut out = String::new();
    while *i < chars.len() {
        let ch = chars[*i];
        if ch == '\\' {
            *i += 1;
            *col += 1;
            let esc = *chars.get(*i).ok_or_else(|| QueryError::Lex {
                line: start_line,
                col: start_col,
                msg: "unterminated escape sequence in string literal".to_owned(),
            })?;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => {
                    return Err(QueryError::Lex {
                        line: *line,
                        col: *col,
                        msg: format!("unsupported escape '\\{other}'"),
                    });
                }
            }
            *i += 1;
            *col += 1;
            continue;
        }
        if ch == '"' {
            *i += 1;
            *col += 1;
            return Ok(out);
        }
        if ch == '\n' {
            *line += 1;
            *col = 1;
        } else {
            *col += 1;
        }
        out.push(ch);
        *i += 1;
    }
    Err(QueryError::Lex {
        line: start_line,
        col: start_col,
        msg: "unterminated string literal".to_owned(),
    })
}
