use crate::provider::ProviderError;
use crate::secret::Weakness;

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
    #[error("the Passphrase has been changed since; restore with the new one")]
    PassphraseChanged,
    #[error("invalid path {0:?}: paths are absolute, like /photos/cat.jpg")]
    InvalidPath(String),
    #[error("no such file or folder: {0}")]
    NotFound(String),
    #[error("already exists: {0}")]
    AlreadyExists(String),
    /// A Put's folder was deleted while the Put was under way.
    #[error("{0} was not stored: its folder was deleted")]
    FolderDeleted(String),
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
    #[error(
        "Chunk {index} of {path} has no Replicas left: every Storage Account that held one was declared Lost or dropped it in a Scrub"
    )]
    ChunkHasNoReplicas { path: String, index: u64 },
    #[error("a Storage Account named {0} already exists")]
    StorageAccountExists(String),
    #[error("a User named {0} already exists")]
    UserExists(String),
    #[error("no User named {0}")]
    UnknownUser(String),
    #[error("no Sign-in {0}")]
    UnknownSignIn(String),
    #[error("no App Password {0}")]
    UnknownAppPassword(String),
    /// A wrong name or Password: which of the two isn't said.
    #[error("wrong name or Password")]
    WrongPassword,
    /// A new Password that won't do (#240).
    #[error("{}", .0.refusal("Password"))]
    WeakPassword(Weakness),
    /// A new Passphrase that won't do (#240).
    #[error("{}", .0.refusal("Passphrase"))]
    WeakPassphrase(Weakness),
    /// A User's or a machine's name that can't be used, and why.
    #[error("{0}")]
    InvalidName(String),
    /// The asking User's Role doesn't allow it, and why.
    #[error("{0}")]
    NotAllowed(String),
    /// The Owner is made only once, on a new Instance.
    #[error("this Instance has its Owner already; sign in instead")]
    AlreadySetUp,
    /// A new Instance has no drive until its Owner is made (ADR 0014).
    #[error(
        "this Instance has no Owner yet; make yours from the desktop app, or with `zenkumo setup`, with the Setup Code in its log"
    )]
    NotSetUp,
    #[error("no Storage Account named {0}")]
    UnknownStorageAccount(String),
    #[error("cannot add {name}: that storage is already Storage Account {existing}")]
    StorageAccountAlreadyAdded { name: String, existing: String },
    #[error(
        "Storage Account {name} belongs to another Zenkumo Instance; taking it over stops that Instance from ever writing to it again{}",
        if *holds_another_drive { ". It holds another drive's files: taking it over won't bring them here, and the account can then no longer restore that drive" } else { "" }
    )]
    OwnedByAnotherInstance {
        name: String,
        /// It holds another drive's Catalog Snapshot.
        holds_another_drive: bool,
    },
    #[error("the new location does not hold Storage Account {0}")]
    NotThisStorageAccount(String),
    #[error(
        "Storage Account {name} cannot be Drained: the other Storage Accounts lack the Room for {chunks} of its Chunk(s); nothing was moved. Add Storage Accounts or free up Room"
    )]
    NoRoomToDrain { name: String, chunks: u64 },
    #[error(
        "Draining Storage Account {name} stopped after adding {replicas_added} Replica(s); it was not removed, and removing it again resumes the Drain"
    )]
    DrainInterrupted {
        name: String,
        replicas_added: u64,
        #[source]
        source: Box<Error>,
    },
    #[error("a Discord Storage Account has 1 to {max} channels, not {channels}")]
    InvalidChannelCount { channels: u32, max: u32 },
    #[error(
        "moving Chunks off the channels being retired from Storage Account {name} stopped after {moved}; it carries on as upkeep"
    )]
    MoveInterrupted {
        name: String,
        moved: u64,
        #[source]
        source: Box<Error>,
    },
    #[error(
        "removing Storage Account {name} without Draining it would destroy the last Replica of {files} file(s); Drain it, delete those files first, or mark it Lost if it is gone for good"
    )]
    RemovalWouldLoseFiles { name: String, files: u64 },
    #[error(
        "Storage Account {name} still has {blobs} unused blob(s) that could not be deleted yet; try again once it is Available"
    )]
    StorageAccountHasGarbage { name: String, blobs: u64 },
    #[error(
        "the Catalog Snapshot could not be stored on Storage Account(s) {}; run `zenkumo snapshot` to retry once they are Available",
        .accounts.join(", ")
    )]
    SnapshotNotStored { accounts: Vec<String> },
    #[error("no readable Catalog Snapshot was found on that Storage Account")]
    NoCatalogSnapshot,
    #[error("this Catalog has schema version {found}, but this Zenkumo reads version {expected}")]
    UnsupportedCatalog { found: i64, expected: i64 },
    #[error(
        "each Chunk needs {needed} Replica(s) on distinct Storage Accounts, but only {found} Storage Account(s) can take one; add Storage Accounts or lower the Replication Factor"
    )]
    NoRoom { needed: u32, found: u32 },
    #[error(
        "the Instance at {0} serves this drive, and is its only writer; make this change with --instance {0}, or stop the Instance"
    )]
    Served(String),
    #[error("cannot serve {0}: an Instance already serves it, or a local command is writing to it")]
    HomeInUse(String),
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error("catalog error: {0}")]
    Catalog(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("corrupt Catalog: {0}")]
    CorruptCatalog(String),
}
