//! Unified error type for `axiom-net`.

use std::fmt;
use std::io;

use axiom_codec::CodecError;
use axiom_engine::EngineError;
use axiom_query::QueryError;

#[derive(Debug)]
pub enum NetError {
    Io(io::Error),
    Codec(CodecError),
    Engine(EngineError),
    Query(QueryError),
    Protocol(String),
    Remote(String),
}

impl From<io::Error> for NetError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<CodecError> for NetError {
    fn from(err: CodecError) -> Self {
        Self::Codec(err)
    }
}

impl From<EngineError> for NetError {
    fn from(err: EngineError) -> Self {
        Self::Engine(err)
    }
}

impl From<QueryError> for NetError {
    fn from(err: QueryError) -> Self {
        Self::Query(err)
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::Engine(e) => write!(f, "engine error: {e}"),
            Self::Query(e) => write!(f, "query error: {e}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Self::Remote(msg) => write!(f, "remote error: {msg}"),
        }
    }
}

impl std::error::Error for NetError {}
