//! The Virtual Drive: Put, Get, List, Move and Delete over Storage Accounts.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::catalog::{Catalog, NewChunk};
use crate::crypto::{KdfCost, MasterKey, random_chunk_id};
use crate::path::{folder_prefix, normalise};
use crate::provider::{LocalDirProvider, Provider};
use crate::{Error, Result};

/// Every Chunk holds this many bytes of file content, except a file's last.
pub const CHUNK_SIZE: usize = 8 * 1024 * 1024;

const CATALOG_FILE: &str = "catalog.db";
const LOCAL_DIR_PROVIDER: &str = "local-dir";

pub struct InitOptions {
    pub passphrase: String,
    /// Folder for the local-directory Provider's blobs.
    pub local_dir: PathBuf,
    pub kdf: KdfCost,
}

/// One entry in a folder listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    File { name: String, size: u64 },
    Folder { name: String },
}

struct StorageAccount {
    id: i64,
    provider: Box<dyn Provider>,
}

pub struct Drive {
    catalog: Catalog,
    key: MasterKey,
    accounts: Vec<StorageAccount>,
}

impl Drive {
    /// Creates a new Virtual Drive whose Zenkumo Instance lives in `home`.
    pub fn init(home: &Path, options: &InitOptions) -> Result<Drive> {
        if options.passphrase.is_empty() {
            return Err(Error::EmptyPassphrase);
        }
        let catalog_file = home.join(CATALOG_FILE);
        if catalog_file.exists() {
            return Err(Error::AlreadyInitialised(home.display().to_string()));
        }
        fs::create_dir_all(home)?;
        let local_dir = std::path::absolute(&options.local_dir)?;
        let provider = LocalDirProvider::create(&local_dir)?;
        let (key, locked) = MasterKey::generate(&options.passphrase, options.kdf)?;
        let catalog = Catalog::create(&catalog_file, &locked)?;
        let config = local_dir.to_str().ok_or_else(|| {
            Error::InvalidPath(format!("{}: not valid UTF-8", local_dir.display()))
        })?;
        let id = catalog.add_storage_account("local", LOCAL_DIR_PROVIDER, config)?;
        Ok(Drive {
            catalog,
            key,
            accounts: vec![StorageAccount {
                id,
                provider: Box::new(provider),
            }],
        })
    }

    /// Opens an existing Virtual Drive; a wrong Passphrase is rejected.
    pub fn open(home: &Path, passphrase: &str) -> Result<Drive> {
        let catalog_file = home.join(CATALOG_FILE);
        if !catalog_file.exists() {
            return Err(Error::NotInitialised(home.display().to_string()));
        }
        let catalog = Catalog::open(&catalog_file)?;
        let key = MasterKey::unlock(passphrase, &catalog.locked_master_key()?)?;
        let mut accounts = Vec::new();
        for record in catalog.storage_accounts()? {
            let provider: Box<dyn Provider> = match record.provider.as_str() {
                LOCAL_DIR_PROVIDER => Box::new(LocalDirProvider::open(&record.config)?),
                other => return Err(Error::CorruptCatalog(format!("unknown Provider {other}"))),
            };
            accounts.push(StorageAccount {
                id: record.id,
                provider,
            });
        }
        Ok(Drive {
            catalog,
            key,
            accounts,
        })
    }

    /// Stores a whole file at `path`, replacing any file already there.
    pub fn put(&mut self, path: &str, mut content: impl Read) -> Result<()> {
        let path = normalise(path)?;
        self.catalog.check_can_hold_file(&path)?;
        // Replication Factor is 1 for now: every Chunk goes to one account.
        let account = self.accounts.first().ok_or_else(|| {
            Error::CorruptCatalog("the Virtual Drive has no Storage Accounts".into())
        })?;

        let mut stored: Vec<NewChunk> = Vec::new();
        let mut size = 0u64;
        let mut buf = vec![0u8; CHUNK_SIZE];
        let result = (|| -> Result<()> {
            loop {
                let n = read_full(&mut content, &mut buf)?;
                if n == 0 {
                    break;
                }
                let id = random_chunk_id();
                self.catalog.expect_blob(&id, account.id)?;
                account
                    .provider
                    .put_blob(&id, &self.key.seal_chunk(&id, &buf[..n]))?;
                stored.push(NewChunk {
                    id,
                    storage_account_id: account.id,
                });
                size += n as u64;
                if n < CHUNK_SIZE {
                    break;
                }
            }
            self.catalog.put_file(&path, size, &stored)
        })();
        // On failure the uploaded Chunks are still garbage, so this also
        // cleans them up.
        self.collect_garbage();
        result
    }

    /// Streams the file at `path` into `out`, one Chunk at a time, checking
    /// each Chunk's integrity. Returns the number of bytes written.
    pub fn get(&self, path: &str, mut out: impl Write) -> Result<u64> {
        let path = normalise(path)?;
        let Some(file) = self.catalog.file(&path)? else {
            return Err(if self.catalog.is_folder(&path)? {
                Error::IsAFolder(path)
            } else {
                Error::NotFound(path)
            });
        };
        let mut written = 0u64;
        for (index, (chunk_id, holders)) in file.chunks.iter().enumerate() {
            let index = index as u64;
            let blob = self
                .fetch(chunk_id, holders)
                .map_err(|source| Error::ChunkUnavailable {
                    path: path.clone(),
                    index,
                    source,
                })?;
            let plain = self
                .key
                .open_chunk(chunk_id, &blob)
                .ok_or_else(|| Error::Integrity {
                    path: path.clone(),
                    index,
                })?;
            out.write_all(&plain)?;
            written += plain.len() as u64;
        }
        if written != file.size {
            return Err(Error::Integrity {
                path,
                index: file.chunks.len() as u64,
            });
        }
        out.flush()?;
        Ok(written)
    }

    /// Lists the files and folders directly inside `folder`.
    pub fn list(&self, folder: &str) -> Result<Vec<Entry>> {
        let folder = normalise(folder)?;
        if let Some(file) = self.catalog.file(&folder)? {
            let name = folder.rsplit('/').next().unwrap_or_default().to_owned();
            return Ok(vec![Entry::File {
                name,
                size: file.size,
            }]);
        }
        let prefix = folder_prefix(&folder);
        let files = self.catalog.files_under(&prefix)?;
        if files.is_empty() && folder != "/" {
            return Err(Error::NotFound(folder));
        }
        let mut entries = BTreeMap::new();
        for (path, size) in files {
            let rest = &path[prefix.len()..];
            let entry = match rest.split_once('/') {
                Some((dir, _)) => Entry::Folder {
                    name: dir.to_owned(),
                },
                None => Entry::File {
                    name: rest.to_owned(),
                    size,
                },
            };
            let name = match &entry {
                Entry::File { name, .. } | Entry::Folder { name } => name.clone(),
            };
            entries.insert(name, entry);
        }
        Ok(entries.into_values().collect())
    }

    /// Moves a file or folder. The destination must not exist.
    pub fn mv(&mut self, from: &str, to: &str) -> Result<()> {
        self.catalog.rename(&normalise(from)?, &normalise(to)?)
    }

    /// Deletes a file, or a folder and everything in it.
    pub fn rm(&mut self, path: &str) -> Result<()> {
        let path = normalise(path)?;
        if path == "/" {
            return Err(Error::InvalidPath(path));
        }
        self.catalog.remove(&path)?;
        self.collect_garbage();
        Ok(())
    }

    fn fetch(
        &self,
        chunk_id: &str,
        holders: &[i64],
    ) -> Result<Vec<u8>, crate::provider::ProviderError> {
        let account = holders
            .iter()
            .find_map(|id| self.storage_account(*id))
            .expect("every Replica's Storage Account is in the Catalog");
        account.provider.get_blob(chunk_id)
    }

    fn storage_account(&self, id: i64) -> Option<&StorageAccount> {
        self.accounts.iter().find(|a| a.id == id)
    }

    /// Deletes blobs no file refers to any more. Failures are left for the
    /// next attempt.
    fn collect_garbage(&self) {
        let Ok(garbage) = self.catalog.garbage() else {
            return;
        };
        for g in garbage {
            let Some(account) = self.storage_account(g.account_id) else {
                continue;
            };
            if account.provider.delete_blob(&g.blob_id).is_ok() {
                let _ = self.catalog.forget_garbage(&g);
            }
        }
    }
}

/// Reads until `buf` is full or the input ends.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}
