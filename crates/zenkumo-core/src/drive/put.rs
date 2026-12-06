//! A Put made a Chunk at a time (#118), so that whoever holds the Drive can
//! let other work run between Chunks. An Instance stores a large upload
//! this way instead of keeping every other request waiting until all of
//! it is stored.
//!
//! An unfinished Put is kept in the Catalog as a file under a path no file
//! can have, so its Chunks are Replicas like any other: a drain moves them,
//! Scrub checks them, and their Room is counted. Finishing gives it its
//! path; until then it is in no listing.
//!
//! Each Chunk is stored in three steps, so the Drive is held only for the
//! Catalog (ADR 0016): [`Drive::prepare_chunk`] on the Drive,
//! [`ChunkUpload::run`] without it, reaching the Providers, then
//! [`Drive::record_chunk`] on the Drive again. [`Drive::put_chunk`] does
//! all three. Several Chunks of one Put may be on their way at once, and
//! recorded in whatever order they arrive (#262).
//!
//! An upload follows its folder: moving a folder moves where the Puts into
//! it will put their files, and deleting it makes them fail.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use super::reach::{Placed, Placing};
use super::{CHUNK_SIZE, Drive, ReplicationFactor, Shortfall};
use crate::catalog::NewChunk;
use crate::crypto::{MasterKey, random_id};
use crate::path::{folder_prefix, normalise};
use crate::provider::ProviderError;
use crate::{Error, Result};

/// The unfinished Puts dropped since the Drive last removed them, by the
/// file ID each is kept under.
#[derive(Clone, Default)]
pub(super) struct DroppedPuts(Arc<Mutex<Vec<i64>>>);

impl DroppedPuts {
    fn take(&self) -> Vec<i64> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Where each unfinished Put will put its file, by the file ID it is kept
/// under; `None` once its folder is deleted.
#[derive(Clone, Default)]
pub(super) struct Destinations(Arc<Mutex<HashMap<i64, Option<String>>>>);

impl Destinations {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Option<String>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Moves the Puts into folder `from` to the same place in `to`.
    pub(super) fn moved(&self, from: &str, to: &str) {
        let prefix = folder_prefix(from);
        for path in self.lock().values_mut().flatten() {
            if let Some(rest) = path.strip_prefix(&prefix) {
                *path = format!("{}{rest}", folder_prefix(to));
            }
        }
    }

    /// Makes the Puts into folder `path` fail.
    pub(super) fn removed(&self, path: &str) {
        let prefix = folder_prefix(path);
        for destination in self.lock().values_mut() {
            if destination.as_ref().is_some_and(|p| p.starts_with(&prefix)) {
                *destination = None;
            }
        }
    }
}

/// A Put begun with [`Drive::begin_put`]. Dropping it unfinished leaves no
/// file; its Chunks are deleted when the next Put begins.
pub struct PutInProgress {
    /// The file it is kept under.
    file_id: i64,
    /// Finished or given up, so nothing is left to remove when dropped.
    settled: bool,
    /// Where it was to put its file when it began.
    path: String,
    destinations: Destinations,
    factor: ReplicationFactor,
    /// Chunks prepared so far: the next one's index.
    chunks: usize,
    /// Chunks recorded so far.
    recorded: usize,
    /// A Chunk shorter than `CHUNK_SIZE` came, so it was the last.
    ended: bool,
    /// Storage Accounts this Put places nothing more on, each with the
    /// Provider error that excluded it, until that is reported.
    excluded: HashMap<i64, Option<ProviderError>>,
    dropped: DroppedPuts,
}

impl fmt::Debug for PutInProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PutInProgress")
            .field("path", &self.path)
            .field("chunks", &self.chunks)
            .finish_non_exhaustive()
    }
}

impl Drop for PutInProgress {
    fn drop(&mut self) {
        self.destinations.lock().remove(&self.file_id);
        if !self.settled {
            self.dropped
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(self.file_id);
        }
    }
}

impl Drive {
    /// Begins a Put of the file at `path`, to be stored with
    /// [`Drive::put_chunk`] and [`Drive::finish_put`].
    pub fn begin_put(&mut self, path: &str) -> Result<PutInProgress> {
        let path = normalise(path)?;
        self.catalog.check_can_hold_file(&path)?;
        self.remove_dropped_puts()?;
        let file_id = self.catalog.begin_put(&format!("put:{}", random_id()))?;
        self.destinations.lock().insert(file_id, Some(path.clone()));
        Ok(PutInProgress {
            file_id,
            settled: false,
            path,
            factor: self.catalog.replication_factor()?,
            chunks: 0,
            recorded: 0,
            ended: false,
            excluded: HashMap::new(),
            dropped: self.dropped_puts.clone(),
            destinations: self.destinations.clone(),
        })
    }

    /// Stores the next Chunk of `put`'s file, fully replicated. Every Chunk
    /// but the last is `CHUNK_SIZE` bytes. On failure the Put is given up,
    /// and the Chunks it stored are deleted.
    ///
    /// # Panics
    ///
    /// If `data` is longer than `CHUNK_SIZE`, or comes after the last
    /// Chunk.
    pub fn put_chunk(&mut self, mut put: PutInProgress, data: &[u8]) -> Result<PutInProgress> {
        let stored = self
            .prepare_chunk(&mut put, data.len())
            .map(|upload| upload.run(data))
            .and_then(|done| self.record_chunk(&mut put, done));
        match stored {
            Ok(()) => Ok(put),
            Err(e) => {
                self.abandon_put(put);
                Err(e)
            }
        }
    }

    /// Prepares storing the next Chunk of `put`'s file, `len` bytes long,
    /// to be uploaded with [`ChunkUpload::run`] without the Drive and
    /// recorded with [`Drive::record_chunk`]. More Chunks may be prepared
    /// before this one is recorded. On failure, give the Put up with
    /// [`Drive::abandon_put`].
    ///
    /// # Panics
    ///
    /// If `len` is more than `CHUNK_SIZE`, or the Chunk comes after the
    /// last one.
    pub fn prepare_chunk(&mut self, put: &mut PutInProgress, len: usize) -> Result<ChunkUpload> {
        assert!(!put.ended, "a Chunk after the last one of {}", put.path);
        assert!(len <= CHUNK_SIZE, "a Chunk of {len} bytes");
        // The Chunk carries the errors to report if it falls short; they
        // come back when it is recorded.
        let excluded = put
            .excluded
            .iter_mut()
            .map(|(&id, failure)| (id, failure.take()))
            .collect();
        let placing = self.placing(random_id(), &[], excluded, put.factor, Shortfall::Fail)?;
        let upload = ChunkUpload {
            file_id: put.file_id,
            index: put.chunks,
            len,
            placing,
            key: self.key.clone(),
        };
        put.chunks += 1;
        put.ended = len < CHUNK_SIZE;
        Ok(upload)
    }

    /// Records a Chunk of `put` that a [`ChunkUpload`] stored. On failure,
    /// give the Put up with [`Drive::abandon_put`].
    ///
    /// # Panics
    ///
    /// If the Chunk is another Put's.
    pub fn record_chunk(&mut self, put: &mut PutInProgress, done: UploadedChunk) -> Result<()> {
        let UploadedChunk {
            file_id,
            index,
            placed,
            len,
            stored_size,
        } = done;
        assert_eq!(file_id, put.file_id, "a Chunk of another Put");
        let recorded = self.record_placed(placed)?;
        for (account_id, failure) in recorded.excluded {
            let entry = put.excluded.entry(account_id).or_default();
            if failure.is_some() {
                *entry = failure;
            }
        }
        let chunk = NewChunk {
            storage_account_ids: recorded.new_holders?,
            id: recorded.id,
            stored_size,
        };
        self.catalog
            .add_put_chunk(put.file_id, index, &chunk, len as u64)?;
        put.recorded += 1;
        Ok(())
    }

    /// Makes `put`'s file appear, replacing any file already at its path.
    ///
    /// # Panics
    ///
    /// If a Chunk prepared for it is not recorded.
    pub fn finish_put(&mut self, mut put: PutInProgress) -> Result<()> {
        assert_eq!(
            put.recorded, put.chunks,
            "{} finished with Chunks unrecorded",
            put.path
        );
        put.settled = true;
        let destination = self.destinations.lock().remove(&put.file_id);
        let result = match destination {
            Some(Some(path)) => self.catalog.finish_put(put.file_id, &path),
            Some(None) => Err(Error::FolderDeleted(put.path.clone())),
            None => self.catalog.finish_put(put.file_id, &put.path),
        };
        if result.is_err() {
            let _ = self.catalog.remove_put(put.file_id);
        }
        // The replaced file's blobs are garbage now, or on failure this
        // Put's own.
        self.collect_garbage();
        // Even a failed Put changes the Catalog, through the garbage it
        // leaves behind.
        self.snapshot_after_change();
        result
    }

    /// Gives up `put`, leaving no file, and deletes the Chunks it stored.
    pub fn abandon_put(&mut self, mut put: PutInProgress) {
        put.settled = true;
        let _ = self.catalog.remove_put(put.file_id);
        self.collect_garbage();
        self.snapshot_after_change();
    }

    /// Removes the unfinished Puts dropped since last time, moving their
    /// Chunks to garbage.
    fn remove_dropped_puts(&mut self) -> Result<()> {
        for file_id in self.dropped_puts.take() {
            self.catalog.remove_put(file_id)?;
        }
        Ok(())
    }
}

/// One Chunk of a Put to store, from [`Drive::prepare_chunk`]. Run it
/// without the Drive.
pub struct ChunkUpload {
    file_id: i64,
    index: usize,
    len: usize,
    placing: Placing,
    key: MasterKey,
}

impl fmt::Debug for ChunkUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChunkUpload")
            .field("index", &self.index)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

/// A Chunk a [`ChunkUpload`] stored, for [`Drive::record_chunk`].
pub struct UploadedChunk {
    file_id: i64,
    index: usize,
    placed: Placed,
    len: usize,
    stored_size: u64,
}

impl fmt::Debug for UploadedChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadedChunk")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl ChunkUpload {
    /// Encrypts `data` and uploads it to the Storage Accounts until it has
    /// enough Replicas.
    ///
    /// # Panics
    ///
    /// If `data` is not as long as the Chunk was prepared to be.
    #[must_use]
    pub fn run(self, data: &[u8]) -> UploadedChunk {
        self.seal(data).run()
    }

    /// Encrypts `data`, so it can be let go of before the Chunk is uploaded
    /// with [`SealedChunk::run`].
    ///
    /// # Panics
    ///
    /// If `data` is not as long as the Chunk was prepared to be.
    #[must_use]
    pub fn seal(self, data: &[u8]) -> SealedChunk {
        assert_eq!(data.len(), self.len, "a Chunk not of the length prepared");
        SealedChunk {
            blob: self.key.seal_chunk(self.placing.id(), data),
            upload: self,
        }
    }
}

/// A Chunk of a Put encrypted, from [`ChunkUpload::seal`].
pub struct SealedChunk {
    upload: ChunkUpload,
    blob: Vec<u8>,
}

impl fmt::Debug for SealedChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedChunk")
            .field("upload", &self.upload)
            .finish_non_exhaustive()
    }
}

impl SealedChunk {
    /// Uploads the Chunk to the Storage Accounts until it has enough
    /// Replicas.
    #[must_use]
    pub fn run(self) -> UploadedChunk {
        let SealedChunk { upload, blob } = self;
        let placed = upload.placing.run(&blob);
        UploadedChunk {
            file_id: upload.file_id,
            index: upload.index,
            placed,
            len: upload.len,
            stored_size: blob.len() as u64,
        }
    }
}
