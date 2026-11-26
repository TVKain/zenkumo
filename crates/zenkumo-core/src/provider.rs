//! The Provider adapter interface, plus the local-directory Provider used
//! for development and tests.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The opaque name of a blob on a Storage Account. For data blobs this is the
/// Chunk's random ID.
pub type BlobId = str;

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("blob {0} not found")]
    NotFound(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// What every Provider adapter must offer: opaque blob storage.
pub trait Provider {
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<(), ProviderError>;
    fn get_blob(&self, id: &BlobId) -> Result<Vec<u8>, ProviderError>;
    /// Deleting a blob that does not exist succeeds.
    fn delete_blob(&self, id: &BlobId) -> Result<(), ProviderError>;
    /// The Provider's current free space in bytes, if it can report it.
    fn free_space(&self) -> Result<Option<u64>, ProviderError>;
}

/// Stores blobs as files in a local folder. A test/dev Provider.
pub struct LocalDirProvider {
    root: PathBuf,
}

impl LocalDirProvider {
    pub fn new(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn blob_path(&self, id: &BlobId) -> PathBuf {
        let shard = id.get(..2).unwrap_or("__");
        self.root.join(shard).join(id)
    }
}

impl Provider for LocalDirProvider {
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<(), ProviderError> {
        let path = self.blob_path(id);
        let dir = path.parent().expect("blob path has a parent");
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(".{id}.tmp"));
        let mut file = fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    fn get_blob(&self, id: &BlobId) -> Result<Vec<u8>, ProviderError> {
        fs::read(self.blob_path(id)).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => ProviderError::NotFound(id.to_owned()),
            _ => e.into(),
        })
    }

    fn delete_blob(&self, id: &BlobId) -> Result<(), ProviderError> {
        match fs::remove_file(self.blob_path(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn free_space(&self) -> Result<Option<u64>, ProviderError> {
        Ok(None)
    }
}
