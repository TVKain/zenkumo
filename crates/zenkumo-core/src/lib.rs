//! Zenkumo core: a Virtual Drive whose files are stored as encrypted Chunks
//! on Storage Accounts. Vocabulary follows `GLOSSARY.md`.

mod catalog;
mod crypto;
mod drive;
mod error;
mod path;
pub mod provider;

pub use crypto::KdfCost;
pub use drive::{CHUNK_SIZE, Drive, Entry, InitOptions};
pub use error::{Error, Result};
