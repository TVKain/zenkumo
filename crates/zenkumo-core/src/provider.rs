//! The Provider adapter interface, plus the local-directory Provider used
//! for development and tests.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

mod discord;

pub use discord::{RateLimits, rate_limits as discord_rate_limits};

/// The opaque name of a blob on a Storage Account. For data blobs this is the
/// Chunk's random ID.
pub type BlobId = str;

/// Where a Provider keeps one blob, in its own terms: on Discord, the
/// message holding it. Opaque outside the Provider, which hands one out from
/// [`Provider::put_blob`] and takes it back as a hint; without it, the
/// Provider finds the blob by its [`BlobId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locator(pub(crate) String);

/// The Owner Marker's blob.
pub(crate) const OWNER_MARKER: &BlobId = "zenkumo-owner";

/// The blob listing the Catalog Snapshots kept on an account.
pub(crate) const SNAPSHOT_INDEX: &BlobId = "zenkumo-snapshots";

/// The blobs Zenkumo looks up by ID alone, with no [`Locator`].
pub(crate) const FOUND_BY_ID: [&BlobId; 2] = [OWNER_MARKER, SNAPSHOT_INDEX];

/// Whether `name` is one Zenkumo gives the blobs [`Provider::list_blobs`]
/// lists: a Chunk's random ID, or `zenkumo-` and more, but not a blob
/// [found by ID](FOUND_BY_ID).
pub(crate) fn listed_name(name: &str) -> bool {
    let chunk = name.len() == 32
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    chunk || (name.starts_with("zenkumo-") && !FOUND_BY_ID.contains(&name))
}

/// One of Zenkumo's blobs, as [`Provider::list_blobs`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedBlob {
    pub id: String,
    pub at: Option<Locator>,
}

/// A page of [`Provider::list_blobs`].
#[derive(Debug, Default)]
pub struct BlobPage {
    pub blobs: Vec<ListedBlob>,
    /// Where the next page starts; `None` after the last.
    pub next: Option<String>,
}

/// What Zenkumo needs to reach one Storage Account on its Provider. Stored
/// encrypted in the Catalog.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "provider", rename_all = "kebab-case")]
pub enum Login {
    /// A folder on this machine; a test/dev Provider.
    LocalDir { path: PathBuf },
    /// A bot posting into the channels of a Discord server.
    Discord {
        token: BotToken,
        /// The home channel's ID: it holds the pins, and a [`Locator`]
        /// naming no channel means it.
        channel: String,
        /// The category of channels the account spreads its blobs over,
        /// home among them. `None` for an account on the home channel
        /// alone, as every account from before 1.7 is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<DiscordCategory>,
        /// Where the Discord API is, if not at Discord: a fake one.
        #[cfg(feature = "test-providers")]
        #[doc(hidden)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api: Option<String>,
    },
    /// A Discord Storage Account still to be made: adding it finds the
    /// category named after it in `server`, or creates one of `channels`
    /// private text channels. Never stored: adding turns it into a
    /// [`Login::Discord`].
    DiscordServer {
        token: BotToken,
        /// The server's ID.
        server: String,
        channels: u32,
        /// Where the Discord API is, if not at Discord: a fake one.
        #[cfg(feature = "test-providers")]
        #[doc(hidden)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api: Option<String>,
    },
    /// A local folder that reports itself as another Provider, so tests can
    /// tell Providers apart.
    #[cfg(feature = "test-providers")]
    #[doc(hidden)]
    Fake { path: PathBuf, kind: FakeKind },
}

/// A Discord server's category of channels, as a Storage Account uses it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscordCategory {
    /// The server's ID.
    pub server: String,
    /// The category's ID.
    pub id: String,
    /// The channels being retired, as the count was lowered: they take no
    /// new blobs, and are deleted once the drive's Chunks are moved off
    /// them (#286).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaving: Vec<String>,
}

/// The most channels a Discord server holds, so the most an account may
/// have.
pub const DISCORD_MAX_CHANNELS: u32 = 500;

/// Channels a new Discord Storage Account is given unless told otherwise.
pub const DISCORD_CHANNELS: u32 = 4;

/// A Discord bot's token, kept out of debug output.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct BotToken(pub String);

impl std::fmt::Debug for BotToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BotToken(..)")
    }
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
            Login::Discord { .. } | Login::DiscordServer { .. } => "discord",
            #[cfg(feature = "test-providers")]
            Login::Fake { kind, .. } => kind.provider_id(),
        }
    }

    /// A bot posting into Discord channel `channel` alone. With test
    /// Providers built in, `ZENKUMO_DISCORD_API` points it at a fake
    /// Discord.
    #[must_use]
    pub fn discord(token: BotToken, channel: String) -> Login {
        Login::Discord {
            token,
            channel,
            category: None,
            #[cfg(feature = "test-providers")]
            api: std::env::var("ZENKUMO_DISCORD_API").ok(),
        }
    }

    /// A bot posting into a category of `channels` channels in Discord
    /// server `server`, made or found when the account is added.
    #[must_use]
    pub fn discord_server(token: BotToken, server: String, channels: u32) -> Login {
        Login::DiscordServer {
            token,
            server,
            channels,
            #[cfg(feature = "test-providers")]
            api: std::env::var("ZENKUMO_DISCORD_API").ok(),
        }
    }

    /// This login, but for a Discord account given by its home channel
    /// alone, which keeps the category `old` gave it.
    #[must_use]
    pub(crate) fn keeping_category(self, old: &Login) -> Login {
        match (self, old) {
            (
                Login::Discord {
                    token,
                    channel,
                    category: None,
                    #[cfg(feature = "test-providers")]
                    api,
                },
                Login::Discord {
                    channel: home,
                    category: Some(category),
                    ..
                },
            ) if channel == *home => Login::Discord {
                token,
                channel,
                category: Some(category.clone()),
                #[cfg(feature = "test-providers")]
                api,
            },
            (login, _) => login,
        }
    }

    /// Where a Discord account's API is.
    fn discord_api(&self) -> &str {
        #[cfg(feature = "test-providers")]
        if let Login::Discord { api: Some(api), .. } | Login::DiscordServer { api: Some(api), .. } =
            self
        {
            return api;
        }
        discord::API
    }

    /// The category of a Discord account that has one.
    #[must_use]
    pub fn discord_category(&self) -> Option<&DiscordCategory> {
        match self {
            Login::Discord { category, .. } => category.as_ref(),
            _ => None,
        }
    }

    /// Whether a blob at `at` is on a channel being retired.
    pub(crate) fn retiring(&self, at: Option<&Locator>) -> bool {
        let (Some(category), Some(at)) = (self.discord_category(), at) else {
            return false;
        };
        at.0.split_once('/')
            .is_some_and(|(channel, _)| category.leaving.iter().any(|l| l == channel))
    }

    /// This Discord account's login with `channels` channels in use: more
    /// are made, private as the first, or the newest but home are marked
    /// leaving, to be retired as upkeep. Only an account with a category
    /// has a count to change.
    pub(crate) fn with_channels(self, channels: u32) -> Result<Login, ProviderError> {
        let api = self.discord_api().to_owned();
        let Login::Discord {
            token,
            channel,
            category: Some(category),
            #[cfg(feature = "test-providers")]
                api: at,
        } = self
        else {
            return Err(ProviderError::Unavailable(
                "only a Discord account on a category of channels has a channel count".into(),
            ));
        };
        let leaving = discord::resize(&api, &token.0, &channel, &category, channels)?;
        Ok(Login::Discord {
            token,
            channel,
            category: Some(DiscordCategory {
                leaving,
                ..category
            }),
            #[cfg(feature = "test-providers")]
            api: at,
        })
    }

    /// Deletes the channels being retired, with whatever is left on them;
    /// returns the login without them.
    pub(crate) fn retire_channels(self) -> Result<Login, ProviderError> {
        let api = self.discord_api().to_owned();
        match self {
            Login::Discord {
                token,
                channel,
                category: Some(mut category),
                #[cfg(feature = "test-providers")]
                    api: at,
            } => {
                discord::delete_channels(&api, &token.0, &category.leaving)?;
                category.leaving.clear();
                Ok(Login::Discord {
                    token,
                    channel,
                    category: Some(category),
                    #[cfg(feature = "test-providers")]
                    api: at,
                })
            }
            login => Ok(login),
        }
    }

    /// The login to store for an account named `name`: relative paths made
    /// absolute, so it keeps working from any working directory, and a
    /// Discord category found, or made if `mode` allows.
    pub(crate) fn settle(self, name: &str, mode: Connect) -> Result<Login, ProviderError> {
        Ok(match self {
            Login::LocalDir { path } => Login::LocalDir {
                path: std::path::absolute(path)?,
            },
            discord @ Login::Discord { .. } => discord,
            Login::DiscordServer {
                token,
                server,
                channels,
                #[cfg(feature = "test-providers")]
                api,
            } => {
                #[cfg(feature = "test-providers")]
                let at = api.as_deref().unwrap_or(discord::API);
                #[cfg(not(feature = "test-providers"))]
                let at = discord::API;
                let create = matches!(mode, Connect::CreateIfMissing).then_some(channels);
                let (channel, category) =
                    discord::settle_category(at, &token.0, &server, name, create)?;
                Login::Discord {
                    token,
                    channel,
                    category: Some(DiscordCategory {
                        server,
                        id: category,
                        leaving: Vec::new(),
                    }),
                    #[cfg(feature = "test-providers")]
                    api,
                }
            }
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
pub(crate) fn connect(login: &Login, mode: Connect) -> Result<Box<dyn Provider>, ProviderError> {
    match login {
        #[cfg(feature = "test-providers")]
        Login::Fake { path, .. } => {
            let beside = |suffix: &str| {
                let mut file = path.as_os_str().to_owned();
                file.push(suffix);
                PathBuf::from(file)
            };
            Ok(Box::new(FakeProvider {
                inner: LocalDirProvider::connect(path, mode)?,
                free_space_file: beside(".free-space"),
                read_delay_file: beside(".read-delay"),
            }))
        }
        Login::LocalDir { path } => Ok(Box::new(LocalDirProvider::connect(path, mode)?)),
        Login::Discord {
            token,
            channel,
            category,
            ..
        } => {
            #[cfg(feature = "test-providers")]
            let api = match login {
                Login::Discord { api: Some(api), .. } => api,
                _ => discord::API,
            };
            #[cfg(not(feature = "test-providers"))]
            let api = discord::API;
            Ok(Box::new(discord::DiscordProvider::connect(
                api,
                &token.0,
                channel,
                category.clone(),
            )))
        }
        Login::DiscordServer { .. } => Err(ProviderError::Unavailable(
            "the Discord Storage Account's channels are not yet made".into(),
        )),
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

impl ProviderError {
    /// The same error again, for another blob that met it: several blobs
    /// may go up in one request.
    #[must_use]
    pub fn again(&self) -> ProviderError {
        match self {
            ProviderError::Unavailable(why) => ProviderError::Unavailable(why.clone()),
            ProviderError::NotFound(id) => ProviderError::NotFound(id.clone()),
            ProviderError::OutOfSpace => ProviderError::OutOfSpace,
            ProviderError::Io(e) => ProviderError::Io(io::Error::new(e.kind(), e.to_string())),
        }
    }
}

/// What every Provider adapter must offer: opaque blob storage, addressed
/// by [`BlobId`]. How a Provider stores and finds blobs is its own affair;
/// where it needs more than the ID, it returns a [`Locator`] for Zenkumo to
/// keep and pass back. Zenkumo looks up two blobs with no Locator: the Owner
/// Marker and the Catalog Snapshot index (`FOUND_BY_ID`). Every blob that
/// is not a Chunk has an ID starting `zenkumo-`. It is `Send` and `Sync` so
/// the Instance can reach it from many threads at once, outside the Drive
/// (ADR 0016).
pub trait Provider: Send + Sync {
    /// Stores `data` as blob `id`. A blob `FOUND_BY_ID` replaces any of
    /// that ID; Zenkumo stores any other ID once per account, but for a
    /// Catalog Snapshot's parts, which may be stored again under the same ID
    /// while the old copy is still listed.
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<Option<Locator>, ProviderError>;
    fn get_blob(&self, id: &BlobId, at: Option<&Locator>) -> Result<Vec<u8>, ProviderError>;
    /// Deleting a blob that does not exist succeeds.
    fn delete_blob(&self, id: &BlobId, at: Option<&Locator>) -> Result<(), ProviderError>;
    /// The Provider's current free space in bytes, if it can report it.
    fn free_space(&self) -> Result<Option<u64>, ProviderError>;
    /// The size of the disk the Provider stores on, if it is one: the
    /// automatic Reserve keeps part of it free.
    fn disk_size(&self) -> Result<Option<u64>, ProviderError> {
        Ok(None)
    }
    /// How many blobs may be uploaded to the account at once.
    fn uploads_at_once(&self) -> usize {
        2
    }
    /// How many channels new blobs spread over, for a Discord account with
    /// a category; `None` for any other.
    fn channel_count(&self) -> Option<u32> {
        None
    }
    /// Whether blobs may share a [`Locator`], as several Chunks on one
    /// Discord message do: deleting one deletes every blob there. Zenkumo
    /// deletes such a blob only once no Replica on the account is there,
    /// and no upload to the account is still to be recorded.
    fn shares_locators(&self) -> bool {
        false
    }
    /// The blobs on the account named as Zenkumo names them, but for the
    /// Owner Marker and the Catalog Snapshot index, a page at a time (#265):
    /// from the first with `from` `None`, then from each page's `next`.
    /// Only what Zenkumo wrote: nothing else on the account is listed.
    fn list_blobs(&self, from: Option<&str>) -> Result<BlobPage, ProviderError>;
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
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<Option<Locator>, ProviderError> {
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
        written?;
        Ok(None)
    }

    fn get_blob(&self, id: &BlobId, _: Option<&Locator>) -> Result<Vec<u8>, ProviderError> {
        fs::read(self.blob_path(id)).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => match self.reachable() {
                Ok(()) => ProviderError::NotFound(id.to_owned()),
                Err(unreachable) => unreachable,
            },
            _ => e.into(),
        })
    }

    fn delete_blob(&self, id: &BlobId, _: Option<&Locator>) -> Result<(), ProviderError> {
        self.reachable()?;
        match fs::remove_file(self.blob_path(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn free_space(&self) -> Result<Option<u64>, ProviderError> {
        self.reachable()?;
        Ok(Some(fs4::available_space(&self.root)?))
    }

    fn disk_size(&self) -> Result<Option<u64>, ProviderError> {
        self.reachable()?;
        Ok(Some(fs4::total_space(&self.root)?))
    }

    /// In name order, a thousand at a time; `next` is the last name listed.
    fn list_blobs(&self, from: Option<&str>) -> Result<BlobPage, ProviderError> {
        const PAGE: usize = 1000;
        self.reachable()?;
        let mut folders: Vec<String> = fs::read_dir(&self.root)?
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().into_string().ok()?;
                entry.file_type().ok()?.is_dir().then_some(name)
            })
            .collect();
        folders.sort();
        let mut page = BlobPage::default();
        for folder in folders {
            // A blob's folder is named after its first two characters.
            if from.is_some_and(|from| folder.as_str() < from.get(..2).unwrap_or(from)) {
                continue;
            }
            let mut names: Vec<String> = fs::read_dir(self.root.join(&folder))?
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .filter(|name| listed_name(name))
                .filter(|name| name.get(..2).unwrap_or("__") == folder)
                .filter(|name| from.is_none_or(|from| name.as_str() > from))
                .collect();
            names.sort();
            for id in names {
                if page.blobs.len() == PAGE {
                    page.next = page.blobs.last().map(|b| b.id.clone());
                    return Ok(page);
                }
                page.blobs.push(ListedBlob { id, at: None });
            }
        }
        Ok(page)
    }
}

/// A local folder posing as another Provider, for tests. Its free space is
/// whatever number is in `<folder>.free-space` (unlimited if there is none),
/// and uploads larger than that fail as out of space. Each read first waits
/// the milliseconds in `<folder>.read-delay`, if there is one, as a slow
/// Provider would.
#[cfg(feature = "test-providers")]
struct FakeProvider {
    inner: LocalDirProvider,
    free_space_file: PathBuf,
    read_delay_file: PathBuf,
}

#[cfg(feature = "test-providers")]
impl Provider for FakeProvider {
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<Option<Locator>, ProviderError> {
        if let Some(free) = self.free_space()? {
            let size = data.len() as u64;
            if size > free {
                return Err(ProviderError::OutOfSpace);
            }
            fs::write(&self.free_space_file, (free - size).to_string())?;
        }
        self.inner.put_blob(id, data)
    }

    fn get_blob(&self, id: &BlobId, at: Option<&Locator>) -> Result<Vec<u8>, ProviderError> {
        if let Some(millis) = fs::read_to_string(&self.read_delay_file)
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            std::thread::sleep(std::time::Duration::from_millis(millis));
        }
        self.inner.get_blob(id, at)
    }

    fn delete_blob(&self, id: &BlobId, at: Option<&Locator>) -> Result<(), ProviderError> {
        self.inner.delete_blob(id, at)
    }

    fn list_blobs(&self, from: Option<&str>) -> Result<BlobPage, ProviderError> {
        self.inner.list_blobs(from)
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
