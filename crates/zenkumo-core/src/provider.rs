//! The Provider adapter interface, plus the local-directory Provider used
//! for development and tests.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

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
    /// Uses `root`, creating it if needed.
    pub fn create(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    /// Uses an existing `root`. Fails rather than silently starting an empty
    /// folder if it has gone missing (e.g. an unmounted disk).
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "local-directory Provider folder {} is missing",
                    root.display()
                ),
            ));
        }
        Ok(Self { root })
    }

    /// Blobs are spread over subfolders named after their first two
    /// characters, so no single folder grows huge.
    fn blob_path(&self, id: &BlobId) -> PathBuf {
        let subfolder = id.get(..2).unwrap_or("__");
        self.root.join(subfolder).join(id)
    }
}

impl Provider for LocalDirProvider {
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<(), ProviderError> {
        let path = self.blob_path(id);
        let dir = path.parent().expect("blob path has a parent");
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(".{id}.tmp"));
        let written = fs::File::create(&tmp)
            .and_then(|mut file| file.write_all(data).and_then(|()| file.sync_all()))
            .and_then(|()| fs::rename(&tmp, &path));
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        Ok(written?)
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
