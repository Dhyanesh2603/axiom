use std::fmt;

use axiom_codec::CodecError;
use axiom_core::AxiomError;
use axiom_storage::StorageError;

/// Unified error type returned by [`crate::AxiomEngine`].
#[derive(Debug)]
pub enum EngineError {
    Core(AxiomError),
    Storage(StorageError),
    Codec(CodecError),
}

impl From<AxiomError> for EngineError {
    fn from(err: AxiomError) -> Self {
        Self::Core(err)
    }
}

impl From<StorageError> for EngineError {
    fn from(err: StorageError) -> Self {
        Self::Storage(err)
    }
}

impl From<CodecError> for EngineError {
    fn from(err: CodecError) -> Self {
        Self::Codec(err)
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(err) => write!(f, "{err}"),
            Self::Storage(err) => write!(f, "{err}"),
            Self::Codec(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for EngineError {}
