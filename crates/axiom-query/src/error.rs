//! Unified error type for AQL lexing, parsing, semantic validation, and execution.

use std::fmt;

use axiom_codec::CodecError;
use axiom_engine::EngineError;
use axiom_storage::StorageError;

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
    Codec(CodecError),
    Storage(StorageError),
}

impl From<EngineError> for QueryError {
    fn from(err: EngineError) -> Self {
        Self::Engine(err)
    }
}

impl From<CodecError> for QueryError {
    fn from(err: CodecError) -> Self {
        Self::Codec(err)
    }
}

impl From<StorageError> for QueryError {
    fn from(err: StorageError) -> Self {
        Self::Storage(err)
    }
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lex { line, col, msg } => write!(f, "lex error at {line}:{col}: {msg}"),
            Self::Parse { line, col, msg } => write!(f, "parse error at {line}:{col}: {msg}"),
            Self::Validation(msg) => write!(f, "validation error: {msg}"),
            Self::Engine(err) => write!(f, "engine error: {err}"),
            Self::Codec(err) => write!(f, "codec error: {err}"),
            Self::Storage(err) => write!(f, "storage error: {err}"),
        }
    }
}

impl std::error::Error for QueryError {}
