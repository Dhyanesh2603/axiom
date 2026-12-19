//! Unified error type for AQL lexing, parsing, semantic validation, and execution.

use std::fmt;

use axiom_engine::EngineError;

#[derive(Debug)]
pub enum QueryError {
    Lex {
        line: usize,
        col: usize,
        msg: String,
    },
    Parse {
        line: usize,
        col: usize,
        msg: String,
    },
    Validation(String),
    Engine(EngineError),
}

impl From<EngineError> for QueryError {
    fn from(err: EngineError) -> Self {
        Self::Engine(err)
    }
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lex { line, col, msg } => write!(f, "lex error at {line}:{col}: {msg}"),
            Self::Parse { line, col, msg } => write!(f, "parse error at {line}:{col}: {msg}"),
            Self::Validation(msg) => write!(f, "validation error: {msg}"),
            Self::Engine(err) => write!(f, "engine error: {err}"),
        }
    }
}

impl std::error::Error for QueryError {}
