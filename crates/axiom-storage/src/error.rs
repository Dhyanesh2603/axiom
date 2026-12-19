use std::fmt;

use axiom_codec::CodecError;
use axiom_core::AxiomError;

/// Errors returned by `axiom-storage` I/O, framing, or crash-recovery operations.
#[derive(Debug)]
pub enum StorageError {
    Io(std::io::Error),
    Codec(CodecError),
    Core(AxiomError),
    CorruptManifest(String),
    CorruptSegment { segment_id: u64, reason: String },
    CorruptWal(String),
    NonMonotonicLsn { previous: u64, found: u64 },
    MissingSegment(u64),
    CorruptBlob { sha256: String, reason: String },
    DbIdMismatch { expected: String, found: String },
    InjectedFault(String),
}

impl From<std::io::Error> for StorageError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<CodecError> for StorageError {
    fn from(err: CodecError) -> Self {
        Self::Codec(err)
    }
}

impl From<AxiomError> for StorageError {
    fn from(err: AxiomError) -> Self {
        Self::Core(err)
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "storage I/O error: {err}"),
            Self::Codec(err) => write!(f, "storage codec error: {err}"),
            Self::Core(err) => write!(f, "storage core validation error: {err}"),
            Self::CorruptManifest(msg) => write!(f, "corrupt manifest: {msg}"),
            Self::CorruptSegment { segment_id, reason } => {
                write!(f, "corrupt segment {segment_id}: {reason}")
            }
            Self::CorruptWal(msg) => write!(f, "corrupt WAL: {msg}"),
            Self::NonMonotonicLsn { previous, found } => {
                write!(
                    f,
                    "non-monotonic WAL LSN: previous {previous}, found {found}"
                )
            }
            Self::MissingSegment(id) => write!(f, "missing segment {id}"),
            Self::CorruptBlob { sha256, reason } => {
                write!(f, "corrupt blob {sha256}: {reason}")
            }
            Self::DbIdMismatch { expected, found } => {
                write!(
                    f,
                    "database ID mismatch: expected {expected}, found {found}"
                )
            }
            Self::InjectedFault(msg) => write!(f, "injected fault: {msg}"),
        }
    }
}

impl std::error::Error for StorageError {}
