//! A Put made a Chunk at a time (#118), so that whoever holds the Drive can
//! let other work run between Chunks. An Instance stores a large upload
//! this way instead of keeping every other request waiting until all of
//! it is stored.
//!
//! An unfinished Put is kept in the Catalog as a file under a path no file
//! can have, so its Chunks are Replicas like any other: a drain moves them,
//! Scrub checks them, and their Room is counted. Finishing gives it its
//! path; until then it is in no listing.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use super::{CHUNK_SIZE, Drive, ReplicationFactor, Shortfall};
use crate::Result;
use crate::catalog::NewChunk;
use crate::crypto::random_id;
use crate::path::normalise;
use crate::provider::ProviderError;

/// The unfinished Puts dropped since the Drive last removed them, by the
/// file ID each is kept under.
#[derive(Clone, Default)]
pub(super) struct DroppedPuts(Arc<Mutex<Vec<i64>>>);

impl DroppedPuts {
    fn take(&self) -> Vec<i64> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// A Put begun with [`Drive::begin_put`]. Dropping it unfinished leaves no
/// file; its Chunks are deleted when the next Put begins.
pub struct PutInProgress {
    /// The file it is kept under.
    file_id: i64,
    /// Finished or given up, so nothing is left to remove when dropped.
    settled: bool,
    path: String,
    factor: ReplicationFactor,
    chunks: usize,
    size: u64,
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
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Drop for PutInProgress {
    fn drop(&mut self) {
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
        Ok(PutInProgress {
            file_id,
            settled: false,
            path,
            factor: self.catalog.replication_factor()?,
            chunks: 0,
            size: 0,
            ended: false,
            excluded: HashMap::new(),
            dropped: self.dropped_puts.clone(),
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
        assert!(!put.ended, "a Chunk after the last one of {}", put.path);
        assert!(data.len() <= CHUNK_SIZE, "a Chunk of {} bytes", data.len());
        match self.place_chunk(&mut put, data) {
            Ok(()) => Ok(put),
            Err(e) => {
                self.abandon_put(put);
                Err(e)
            }
        }
    }

    fn place_chunk(&mut self, put: &mut PutInProgress, data: &[u8]) -> Result<()> {
        let mut targets = self.placement_targets()?;
        for target in &mut targets {
            if let Some(failure) = put.excluded.get_mut(&target.account.id) {
                target.excluded = true;
                target.failure = failure.take();
            }
        }
        let id = random_id();
        let blob = self.key.seal_chunk(&id, data);
        let placed = self.place_replicas(
            &mut targets,
            put.factor,
            &id,
            &blob,
            Vec::new(),
            Shortfall::Fail,
        );
        for target in &mut targets {
            if target.excluded {
                let failure = target.failure.take();
                let entry = put.excluded.entry(target.account.id).or_default();
                if failure.is_some() {
                    *entry = failure;
                }
            }
        }
        drop(targets);
        let chunk = NewChunk {
            id,
            storage_account_ids: placed?,
            stored_size: blob.len() as u64,
        };
        put.size += data.len() as u64;
        self.catalog
            .add_put_chunk(put.file_id, put.chunks, &chunk, put.size)?;
        put.chunks += 1;
        put.ended = data.len() < CHUNK_SIZE;
        Ok(())
    }

    /// Makes `put`'s file appear, replacing any file already at its path.
    pub fn finish_put(&mut self, mut put: PutInProgress) -> Result<()> {
        put.settled = true;
        let result = self.catalog.finish_put(put.file_id, &put.path);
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
