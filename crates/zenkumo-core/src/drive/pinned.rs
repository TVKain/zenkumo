//! A file as it was when a reader began (#73). A Get that reads a Chunk at
//! a time, as WebDAV does, reads the file it started on to the end, though
//! a Put replaces it partway: never some Chunks of one and some of another.
//!
//! The pinned file keeps the replaced Chunks' blobs from being deleted as
//! garbage until it is dropped; they are deleted with the next change's
//! garbage after that.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

use super::{CHUNK_SIZE, Drive};
use crate::catalog::ChunkReplicas;
use crate::path::normalise;
use crate::{Error, Result};

/// How many pinned files hold each blob, by blob ID.
#[derive(Clone, Default)]
pub(super) struct Pins(Arc<Mutex<HashMap<String, usize>>>);

impl Pins {
    pub(super) fn holds(&self, blob_id: &str) -> bool {
        self.lock().contains_key(blob_id)
    }

    /// Keeps `blob_id` from garbage until as many [`Pins::unpin`]s.
    pub(super) fn pin(&self, blob_id: &str) {
        *self.lock().entry(blob_id.to_owned()).or_default() += 1;
    }

    pub(super) fn unpin(&self, blob_id: &str) {
        let mut pins = self.lock();
        if let Some(n) = pins.get_mut(blob_id) {
            *n -= 1;
            if *n == 0 {
                pins.remove(blob_id);
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, usize>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A file pinned by [`Drive::pin`]: read it with [`Drive::get_pinned`].
pub struct PinnedFile {
    path: String,
    size: u64,
    chunks: Vec<ChunkReplicas>,
    pins: Pins,
}

impl PinnedFile {
    /// The file's size when it was pinned.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }
}

impl Drop for PinnedFile {
    fn drop(&mut self) {
        for chunk in &self.chunks {
            self.pins.unpin(&chunk.id);
        }
    }
}

impl Drive {
    /// Pins the file at `path` as it is now, to be read with
    /// [`Drive::get_pinned`] even after it is replaced or deleted.
    pub fn pin(&self, path: &str) -> Result<PinnedFile> {
        let path = normalise(path)?;
        let Some(file) = self.catalog.file(&path)? else {
            return Err(if self.catalog.is_folder(&path)? {
                Error::IsAFolder(path)
            } else {
                Error::NotFound(path)
            });
        };
        for chunk in &file.chunks {
            self.pins.pin(&chunk.id);
        }
        Ok(PinnedFile {
            path,
            size: file.size,
            chunks: file.chunks,
            pins: self.pins.clone(),
        })
    }

    /// Writes `len` bytes of the pinned `file` from `offset` (fewer at its
    /// end) to `out`, returning how many. Each Chunk is read from where it
    /// was when pinned, or from where a drain or Repair has moved it since.
    pub fn get_pinned(
        &self,
        file: &PinnedFile,
        offset: u64,
        len: u64,
        mut out: impl Write,
    ) -> Result<u64> {
        const C: u64 = CHUNK_SIZE as u64;
        let end = offset.saturating_add(len).min(file.size);
        let mut written = 0u64;
        if offset < end {
            // Every Chunk but the last holds exactly CHUNK_SIZE bytes.
            for index in offset / C..=(end - 1) / C {
                let integrity = || Error::Integrity {
                    path: file.path.clone(),
                    index,
                };
                let chunk = usize::try_from(index)
                    .ok()
                    .and_then(|i| file.chunks.get(i))
                    .ok_or_else(integrity)?;
                let mut holders = chunk.holders.clone();
                for holder in self.catalog.holders_of(&chunk.id)? {
                    if !holders.contains(&holder) {
                        holders.push(holder);
                    }
                }
                let plain = self
                    .read_chunk(&chunk.id, &holders)
                    .map_err(|failure| failure.for_chunk(file.path.clone(), index))?
                    .plain;
                let start = index * C;
                if plain.len() as u64 != C.min(file.size - start) {
                    return Err(integrity());
                }
                let from =
                    usize::try_from(offset.saturating_sub(start)).map_err(|_| integrity())?;
                let to = usize::try_from(end - start)
                    .map_err(|_| integrity())?
                    .min(plain.len());
                out.write_all(&plain[from..to])?;
                written += (to - from) as u64;
            }
        }
        out.flush()?;
        Ok(written)
    }
}
