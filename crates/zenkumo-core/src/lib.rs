//! Zenkumo core: a Virtual Drive whose files are stored as encrypted Chunks
//! on Storage Accounts. Vocabulary follows `GLOSSARY.md`.

mod catalog;
mod crypto;
mod drive;
mod error;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing;
mod home_lock;
mod owner_marker;
mod path;
pub mod provider;
mod secret;
mod size;
mod snapshot;
#[cfg(feature = "test-providers")]
#[doc(hidden)]
pub mod testing;

pub use crypto::KdfCost;
pub use drive::accounts::{
    NewStorageAccount, StorageAccountEdit, StorageAccountInfo, StorageAccountState, Takeover,
};
pub use drive::channels::{MoveInProgress, MoveReport};
pub use drive::in_steps::{
    Prepared, Progress, RemovalInProgress, RepairInProgress, ScrubInProgress, UpkeepTurn,
    UpkeepTurnDone,
};
pub use drive::pinned::{ChunkFetch, PinnedFile};
pub use drive::purge::{PurgeInProgress, PurgeReport};
pub use drive::put::{ChunkUpload, PutInProgress, SealedChunk, UploadedChunk};
pub use drive::reach::{DeletedGarbage, GarbageDeletion};
pub use drive::snapshots::{RestoreOptions, RestoreReport, SnapshotSchedule};
pub use drive::users::{
    Act, AppPassword, AppPasswordSecret, AppPasswordUser, LockedDrive, NewAppPassword, Role,
    SetupCode, SignIn, SignInSecret, SignedIn, User,
};
pub use drive::{
    CHUNK_SIZE, Drive, Entry, InitOptions, InvalidReplicationFactor, LastScrub, Removal,
    RemovalReport, RepairReport, ReplicationFactor, ScrubReport, Stat,
};
pub use error::{Error, Result};
pub use home_lock::{LocalWriteLock, ServingLock};
#[cfg(feature = "test-providers")]
pub use provider::FakeKind;
pub use provider::{BotToken, DISCORD_CHANNELS, DISCORD_MAX_CHANNELS, DiscordCategory, Login};
pub use secret::{MIN_SECRET_CHARS, Weakness, weakness};
pub use size::parse_size;
