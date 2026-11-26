//! The Provider adapter interface, plus the local-directory Provider used
//! for development and tests.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

/// The opaque name of a blob on a Storage Account. For data blobs this is the
/// Chunk's random ID.
pub type BlobId = str;

/// What Zenkumo needs to reach one Storage Account on its Provider. Stored
/// encrypted in the Catalog.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "provider", rename_all = "kebab-case")]
pub enum Login {
    /// A folder on this machine; a test/dev Provider.
    LocalDir { path: PathBuf },
    /// A local folder that reports itself as another Provider, so tests can
    /// tell Providers apart.
    #[cfg(feature = "test-providers")]
    #[doc(hidden)]
    Fake { path: PathBuf, kind: FakeKind },
}

/// The pretend Provider a [`Login::Fake`] reports.
#[cfg(feature = "test-providers")]
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FakeKind {
    Alpha,
    Beta,
}

#[cfg(feature = "test-providers")]
impl FakeKind {
    fn provider_id(self) -> &'static str {
        match self {
            FakeKind::Alpha => "fake-alpha",
            FakeKind::Beta => "fake-beta",
        }
    }
}

impl Login {
    /// The Provider's name, as shown to the user.
    #[must_use]
    pub fn provider(&self) -> &'static str {
        match self {
            Login::LocalDir { .. } => "local-dir",
            #[cfg(feature = "test-providers")]
            Login::Fake { kind, .. } => kind.provider_id(),
        }
    }

    /// Makes relative paths absolute, so the login keeps working from any
    /// working directory.
    pub(crate) fn absolutise(self) -> io::Result<Login> {
        Ok(match self {
            Login::LocalDir { path } => Login::LocalDir {
                path: std::path::absolute(path)?,
            },
            #[cfg(feature = "test-providers")]
            Login::Fake { path, kind } => Login::Fake {
                path: std::path::absolute(path)?,
                kind,
            },
        })
    }
}

/// Whether connecting may create the Storage Account's storage area.
#[derive(Clone, Copy)]
pub(crate) enum Connect {
    CreateIfMissing,
    ExistingOnly,
}

/// Connects to the Storage Account a login describes.
pub(crate) fn connect(login: &Login, mode: Connect) -> io::Result<Box<dyn Provider>> {
    match login {
        #[cfg(feature = "test-providers")]
        Login::Fake { path, .. } => {
            let mut free_space_file = path.as_os_str().to_owned();
            free_space_file.push(".free-space");
            Ok(Box::new(FakeProvider {
                inner: LocalDirProvider::connect(path, mode)?,
                free_space_file: free_space_file.into(),
            }))
        }
        Login::LocalDir { path } => Ok(Box::new(LocalDirProvider::connect(path, mode)?)),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("Storage Account unavailable: {0}")]
    Unavailable(String),
    #[error("blob {0} not found")]
    NotFound(String),
    #[error("Storage Account is out of space")]
    OutOfSpace,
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
    fn connect(root: &std::path::Path, mode: Connect) -> io::Result<Self> {
        match mode {
            Connect::CreateIfMissing => Self::create(root),
            Connect::ExistingOnly => Self::open(root),
        }
    }

    /// Uses `root`, creating it if needed.
    pub fn create(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    /// Uses an existing `root`. Fails rather than silently starting an empty
    /// folder if it has gone missing (e.g. an unmounted disk).
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let provider = Self { root: root.into() };
        provider.check_root()?;
        Ok(provider)
    }

    /// Checked before every operation too: while the folder is missing, its
    /// blobs are unreachable, not deleted, and must not be recreated empty.
    fn check_root(&self) -> io::Result<()> {
        if self.root.is_dir() {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "local-directory Provider folder {} is missing",
                self.root.display()
            ),
        ))
    }

    fn reachable(&self) -> Result<(), ProviderError> {
        self.check_root()
            .map_err(|e| ProviderError::Unavailable(e.to_string()))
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
        self.reachable()?;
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
            io::ErrorKind::NotFound => match self.reachable() {
                Ok(()) => ProviderError::NotFound(id.to_owned()),
                Err(unreachable) => unreachable,
            },
            _ => e.into(),
        })
    }

    fn delete_blob(&self, id: &BlobId) -> Result<(), ProviderError> {
        self.reachable()?;
        match fs::remove_file(self.blob_path(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn free_space(&self) -> Result<Option<u64>, ProviderError> {
        Ok(None)
    }
}

/// A local folder posing as another Provider, for tests. Its free space is
/// whatever number is in `<folder>.free-space` (unlimited if there is none),
/// and uploads larger than that fail as out of space.
#[cfg(feature = "test-providers")]
struct FakeProvider {
    inner: LocalDirProvider,
    free_space_file: PathBuf,
}

#[cfg(feature = "test-providers")]
impl Provider for FakeProvider {
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<(), ProviderError> {
        if let Some(free) = self.free_space()? {
            let size = data.len() as u64;
            if size > free {
                return Err(ProviderError::OutOfSpace);
            }
            fs::write(&self.free_space_file, (free - size).to_string())?;
        }
        self.inner.put_blob(id, data)
    }

    fn get_blob(&self, id: &BlobId) -> Result<Vec<u8>, ProviderError> {
        self.inner.get_blob(id)
    }

    fn delete_blob(&self, id: &BlobId) -> Result<(), ProviderError> {
        self.inner.delete_blob(id)
    }

    fn free_space(&self) -> Result<Option<u64>, ProviderError> {
        match fs::read_to_string(&self.free_space_file) {
            Ok(text) => text
                .trim()
                .parse()
                .map(Some)
                .map_err(|_| ProviderError::Unavailable("bad free-space file".into())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}
