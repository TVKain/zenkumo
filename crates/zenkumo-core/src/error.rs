use crate::provider::ProviderError;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("a Virtual Drive already exists at {0}")]
    AlreadyInitialised(String),
    #[error("no Virtual Drive at {0}; run `zenkumo init` first")]
    NotInitialised(String),
    #[error("the Passphrase cannot be empty")]
    EmptyPassphrase,
    #[error("wrong Passphrase")]
    WrongPassphrase,
    #[error("invalid path {0:?}: paths are absolute, like /photos/cat.jpg")]
    InvalidPath(String),
    #[error("no such file or folder: {0}")]
    NotFound(String),
    #[error("already exists: {0}")]
    AlreadyExists(String),
    #[error("{0} is a file, not a folder")]
    NotAFolder(String),
    #[error("{0} is a folder; only files can be read")]
    IsAFolder(String),
    #[error("cannot move {from} inside itself ({to})")]
    MoveIntoSelf { from: String, to: String },
    #[error(
        "integrity check failed for {path}, Chunk {index}: the stored data was altered or corrupted"
    )]
    Integrity { path: String, index: u64 },
    #[error("Chunk {index} of {path} is unavailable: {source}")]
    ChunkUnavailable {
        path: String,
        index: u64,
        #[source]
        source: ProviderError,
    },
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error("catalog error: {0}")]
    Catalog(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("corrupt Catalog: {0}")]
    CorruptCatalog(String),
}
