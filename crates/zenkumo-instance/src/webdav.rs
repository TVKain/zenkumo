//! The Virtual Drive as a WebDAV filesystem, so a computer's file manager can
//! reach it (ADR 0007).
//!
//! A Put is stored as it arrives, each Chunk once enough of it has come,
//! taking the Drive a Chunk at a time so other requests are served
//! meanwhile (#118, #123). Until the upload ends its file is in no listing,
//! and any file it replaces stays as it was. The Put completes once every
//! Chunk is fully replicated; if it fails, or the client hangs up, it
//! leaves no file and its Chunks are deleted. A Get fetches
//! one Chunk at a time, only those covering what the client reads, so a
//! `Range` request touches just the Chunks it needs.
//!
//! Each Chunk reaches the Providers without the Drive (ADR 0016): the
//! Drive is taken to prepare the upload or download and to record it, so a
//! rename or a listing is answered while Chunks are on their way. A Put
//! reads its next Chunks while earlier ones are on their way, up to
//! [`MIB_IN_FLIGHT`](crate::server::MIB_IN_FLIGHT) across the Instance (#262).

use std::fmt;
use std::io::{self, SeekFrom};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use axum::http::StatusCode;
use bytes::{Buf, Bytes};
use dav_server::davpath::DavPath;
use dav_server::fs::{
    DavDirEntry, DavFile, DavFileSystem, DavMetaData, DavProp, FsError, FsFuture, FsResult,
    FsStream, OpenOptions, ReadDirMeta,
};
use futures_util::{FutureExt, stream};
use zenkumo_core::{CHUNK_SIZE, Drive, Error, PinnedFile, PutInProgress, Stat};

use crate::server::{Instance, MIB_IN_FLIGHT, Phase};

/// The Instance's Virtual Drive, seen as a filesystem.
#[derive(Clone)]
pub(crate) struct DriveFs {
    instance: Arc<Instance>,
    /// Whether a Get fetches its first Chunk before answering, so a file
    /// that cannot be read is refused with a status instead of cut off.
    /// Not for a range read, which may never touch the first Chunk.
    first_chunk_up_front: bool,
}

impl DriveFs {
    pub(crate) fn new(instance: Arc<Instance>) -> DriveFs {
        DriveFs {
            instance,
            first_chunk_up_front: false,
        }
    }

    /// The same drive, for a Get of the whole file.
    pub(crate) fn for_a_whole_get(&self) -> DriveFs {
        DriveFs {
            first_chunk_up_front: true,
            ..self.clone()
        }
    }

    /// The plaintext of the Chunk of `file` that starts at `start`.
    async fn fetch_chunk(&self, file: &Arc<PinnedFile>, start: u64) -> FsResult<Bytes> {
        let file = Arc::clone(file);
        let plain = self
            .reaching(
                move |drive| drive.prepare_fetch(&file, chunk_index(start)),
                zenkumo_core::ChunkFetch::run,
                |_, plain| plain,
            )
            .await?;
        Ok(Bytes::from(plain))
    }

    /// Runs work that reaches the Providers, on a blocking thread: `prepare`
    /// on the unlocked Drive, `run` without it, then `record` on it again.
    /// Whatever happens to the request, what `run` did is recorded.
    fn reaching<J: Send + 'static, D: Send + 'static, T: Send + 'static>(
        &self,
        prepare: impl FnOnce(&mut Drive) -> zenkumo_core::Result<J> + Send + 'static,
        run: impl FnOnce(J) -> D + Send + 'static,
        record: impl FnOnce(&mut Drive, D) -> zenkumo_core::Result<T> + Send + 'static,
    ) -> FsFuture<'static, T> {
        let instance = Arc::clone(&self.instance);
        async move {
            tokio::task::spawn_blocking(move || {
                let job = {
                    let mut phase = instance.phase();
                    let Phase::Unlocked(drive) = &mut *phase else {
                        return Err(FsError::Forbidden);
                    };
                    prepare(drive).map_err(fs_error)?
                };
                let done = run(job);
                let mut phase = instance.phase();
                let Phase::Unlocked(drive) = &mut *phase else {
                    return Err(FsError::Forbidden);
                };
                record(drive, done).map_err(fs_error)
            })
            .await
            .unwrap_or(Err(FsError::GeneralFailure))
        }
        .boxed()
    }

    /// Runs `work` on the unlocked Drive, on a blocking thread.
    fn with_drive<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Drive) -> zenkumo_core::Result<T> + Send + 'static,
    ) -> FsFuture<'static, T> {
        let instance = Arc::clone(&self.instance);
        async move {
            tokio::task::spawn_blocking(move || {
                let mut phase = instance.phase();
                let Phase::Unlocked(drive) = &mut *phase else {
                    return Err(FsError::Forbidden);
                };
                work(drive).map_err(fs_error)
            })
            .await
            .unwrap_or(Err(FsError::GeneralFailure))
        }
        .boxed()
    }
}

/// The Virtual Drive path a WebDAV path names.
fn drive_path(path: &DavPath) -> FsResult<String> {
    let path = std::str::from_utf8(path.as_bytes()).map_err(|_| FsError::Forbidden)?;
    Ok(if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    })
}

/// A Chunk's index in its file, from where it starts.
fn chunk_index(start: u64) -> u64 {
    start / CHUNK_SIZE as u64
}

fn parent_of(path: &str) -> &str {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/",
        Some((parent, _)) => parent,
    }
}

fn fs_error(e: Error) -> FsError {
    match e {
        Error::NotFound(_) | Error::NotAFolder(_) | Error::FolderDeleted(_) => FsError::NotFound,
        Error::AlreadyExists(_) => FsError::Exists,
        Error::IsAFolder(_) | Error::InvalidPath(_) | Error::MoveIntoSelf { .. } => {
            FsError::Forbidden
        }
        Error::NoRoom { .. } => FsError::InsufficientStorage,
        // A Storage Account the Instance relies on did not answer.
        Error::ChunkUnavailable { .. } => {
            eprintln!("zenkumo: {e}");
            FsError::IsRemote
        }
        e => {
            eprintln!("zenkumo: {e}");
            FsError::GeneralFailure
        }
    }
}

impl DavFileSystem for DriveFs {
    fn open<'a>(
        &'a self,
        path: &'a DavPath,
        options: OpenOptions,
    ) -> FsFuture<'a, Box<dyn DavFile>> {
        async move {
            let path = drive_path(path)?;
            if options.write {
                self.open_for_put(path, &options).await
            } else {
                self.open_for_get(path).await
            }
        }
        .boxed()
    }

    fn read_dir<'a>(
        &'a self,
        path: &'a DavPath,
        _meta: ReadDirMeta,
    ) -> FsFuture<'a, FsStream<Box<dyn DavDirEntry>>> {
        async move {
            let folder = drive_path(path)?;
            let entries = self
                .with_drive(move |drive| {
                    let prefix = format!("{}/", folder.trim_end_matches('/'));
                    drive
                        .list(&folder)?
                        .into_iter()
                        .map(|entry| {
                            let name = match entry {
                                zenkumo_core::Entry::File { name, .. }
                                | zenkumo_core::Entry::Folder { name } => name,
                            };
                            let stat = drive.stat(&format!("{prefix}{name}"))?;
                            Ok(Child {
                                name,
                                meta: Meta(stat),
                            })
                        })
                        .collect::<zenkumo_core::Result<Vec<_>>>()
                })
                .await?;
            let entries = entries
                .into_iter()
                .map(|child| Ok(Box::new(child) as Box<dyn DavDirEntry>));
            Ok(Box::pin(stream::iter(entries)) as FsStream<_>)
        }
        .boxed()
    }

    fn metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        async move {
            let path = drive_path(path)?;
            let stat = self.with_drive(move |drive| drive.stat(&path)).await?;
            Ok(Box::new(Meta(stat)) as Box<dyn DavMetaData>)
        }
        .boxed()
    }

    fn symlink_metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        self.metadata(path)
    }

    fn create_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        async move {
            let path = drive_path(path)?;
            self.with_drive(move |drive| drive.mkdir(&path)).await
        }
        .boxed()
    }

    fn remove_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        self.remove(path)
    }

    fn remove_file<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        self.remove(path)
    }

    fn rename<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        async move {
            let (from, to) = (drive_path(from)?, drive_path(to)?);
            self.with_drive(move |drive| drive.mv(&from, &to)).await
        }
        .boxed()
    }

    /// Copies one file: a COPY of a folder is made of these, folder by
    /// folder. A Chunk belongs to one file, so the copy reads each Chunk
    /// back and Puts it again, taking the Drive a Chunk at a time (#118).
    fn copy<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        async move {
            let (from, to) = (drive_path(from)?, drive_path(to)?);
            let file = Arc::new(self.with_drive(move |drive| drive.pin(&from)).await?);
            let mut put = Pipeline::begin(self, to).await?;
            for start in (0..file.size()).step_by(CHUNK_SIZE) {
                let plain = self.fetch_chunk(&file, start).await?;
                put.store(plain.to_vec()).await?;
            }
            put.finish().await
        }
        .boxed()
    }

    /// The drive keeps no properties of its own, so each one a PROPPATCH
    /// sets or removes is refused by itself. The Win32 times and attributes
    /// Windows sets after each upload never reach here: dav-server
    /// acknowledges them, and Windows gives up on the file if they fail.
    fn patch_props<'a>(
        &'a self,
        _path: &'a DavPath,
        patch: Vec<(bool, DavProp)>,
    ) -> FsFuture<'a, Vec<(StatusCode, DavProp)>> {
        let refused = patch
            .into_iter()
            .map(|(_, prop)| (StatusCode::FORBIDDEN, prop))
            .collect();
        async move { Ok(refused) }.boxed()
    }
}

impl DriveFs {
    fn remove<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        async move {
            let path = drive_path(path)?;
            self.with_drive(move |drive| drive.rm(&path)).await
        }
        .boxed()
    }

    async fn open_for_put(
        &self,
        path: String,
        options: &OpenOptions,
    ) -> FsResult<Box<dyn DavFile>> {
        // A Put replaces the whole file; writing part of one is not offered.
        if options.append {
            return Err(FsError::NotImplemented);
        }
        let target = path.clone();
        let (in_a_folder, existing) = self
            .with_drive(move |drive| {
                let in_a_folder = matches!(drive.stat(parent_of(&target)), Ok(Stat::Folder { .. }));
                let existing = match drive.stat(&target) {
                    Ok(stat) => Some(stat),
                    Err(Error::NotFound(_)) => None,
                    Err(e) => return Err(e),
                };
                Ok((in_a_folder, existing))
            })
            .await?;
        match existing {
            Some(Stat::Folder { .. }) => return Err(FsError::Forbidden),
            Some(Stat::File { .. }) if options.create_new => return Err(FsError::Exists),
            None if !options.create || !in_a_folder => return Err(FsError::NotFound),
            // Only a LOCK opens without truncating, and only where there is
            // no file: it makes an empty one there (RFC 4918, 9.10.4), as
            // Finder and Office do before writing a new file.
            None if !options.truncate => {
                let target = path.clone();
                self.with_drive(move |drive| drive.put(&target, io::empty()))
                    .await?;
                return Ok(Box::new(Upload {
                    put: None,
                    chunk: Vec::new(),
                    written: 0,
                    failed: false,
                }));
            }
            Some(Stat::File { .. }) if !options.truncate => return Err(FsError::NotImplemented),
            _ => {}
        }
        let put = Pipeline::begin(self, path).await?;
        Ok(Box::new(Upload {
            put: Some(put),
            chunk: Vec::with_capacity(CHUNK_SIZE),
            written: 0,
            failed: false,
        }))
    }

    async fn open_for_get(&self, path: String) -> FsResult<Box<dyn DavFile>> {
        let target = path.clone();
        let (stat, file) = self
            .with_drive(move |drive| {
                let stat = drive.stat(&target)?;
                // A folder, which WebDAV does not GET.
                let Stat::File { .. } = stat else {
                    return Ok((stat, None));
                };
                Ok((stat, Some(drive.pin(&target)?)))
            })
            .await?;
        let Some(file) = file else {
            return Err(FsError::Forbidden);
        };
        let file = Arc::new(file);
        let chunk = if self.first_chunk_up_front && file.size() > 0 {
            Some((0, self.fetch_chunk(&file, 0).await?))
        } else {
            None
        };
        Ok(Box::new(Download {
            fs: self.clone(),
            path,
            meta: Meta(stat),
            size: file.size(),
            file,
            position: 0,
            chunk,
        }))
    }
}

/// What is at a path, as WebDAV asks about it.
#[derive(Debug, Clone)]
struct Meta(Stat);

impl DavMetaData for Meta {
    fn len(&self) -> u64 {
        match self.0 {
            Stat::File { size, .. } => size,
            Stat::Folder { .. } => 0,
        }
    }

    fn modified(&self) -> FsResult<SystemTime> {
        match self.0 {
            Stat::File { modified, .. } | Stat::Folder { modified } => Ok(modified),
        }
    }

    fn is_dir(&self) -> bool {
        matches!(self.0, Stat::Folder { .. })
    }

    fn is_symlink(&self) -> bool {
        false
    }
}

/// One file or folder inside a listed folder.
struct Child {
    name: String,
    meta: Meta,
}

impl DavDirEntry for Child {
    fn name(&self) -> Vec<u8> {
        self.name.clone().into_bytes()
    }

    fn metadata(&'_ self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        let meta: Box<dyn DavMetaData> = Box::new(self.meta.clone());
        futures_util::future::ready(Ok(meta)).boxed()
    }
}

/// A Put on its way in, stored a Chunk at a time as it comes, and made to
/// appear when it is flushed.
struct Upload {
    /// Taken when the upload is finished. `None` for the empty file a LOCK
    /// makes, which takes no writes.
    put: Option<Pipeline>,
    /// What has come of the Chunk being received.
    chunk: Vec<u8>,
    written: u64,
    /// A Chunk could not be stored, so the Put was given up.
    failed: bool,
}

impl fmt::Debug for Upload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Upload")
            .field("written", &self.written)
            .finish_non_exhaustive()
    }
}

impl Upload {
    async fn write(&mut self, mut data: &[u8]) -> FsResult<()> {
        if self.put.is_none() {
            return Err(FsError::GeneralFailure);
        }
        self.written += data.len() as u64;
        while !data.is_empty() {
            let n = (CHUNK_SIZE - self.chunk.len()).min(data.len());
            self.chunk.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.chunk.len() == CHUNK_SIZE {
                self.store_chunk().await?;
            }
        }
        Ok(())
    }

    /// Sends the Chunk received so far on its way, and starts the next.
    async fn store_chunk(&mut self) -> FsResult<()> {
        let put = self.put.as_mut().ok_or(FsError::GeneralFailure)?;
        let chunk = std::mem::replace(&mut self.chunk, Vec::with_capacity(CHUNK_SIZE));
        // Given up on failing, so a later flush must not report it stored.
        self.failed = true;
        put.store(chunk).await?;
        self.failed = false;
        Ok(())
    }
}

impl Drop for Upload {
    /// An upload never flushed, as when the client hangs up, is given up at
    /// once, deleting the Chunks it stored.
    fn drop(&mut self) {
        if let Some(put) = self.put.take() {
            put.abandon();
        }
    }
}

/// A Put whose Chunks are stored side by side: each is prepared on the
/// Drive in turn, then reaches the Providers and is recorded on its own
/// while the next ones are read (#262).
struct Pipeline {
    fs: DriveFs,
    put: Arc<Mutex<PutInProgress>>,
    /// The Chunks on their way, each holding its MiB among
    /// [`MIB_IN_FLIGHT`](crate::server::MIB_IN_FLIGHT).
    storing: Vec<tokio::task::JoinHandle<FsResult<()>>>,
}

impl Pipeline {
    async fn begin(fs: &DriveFs, path: String) -> FsResult<Pipeline> {
        let put = fs.with_drive(move |drive| drive.begin_put(&path)).await?;
        Ok(Pipeline {
            fs: fs.clone(),
            put: Arc::new(Mutex::new(put)),
            storing: Vec::new(),
        })
    }

    /// Sends `chunk` on its way as the Put's next Chunk, once there is a
    /// place among [`MIB_IN_FLIGHT`]. Fails if an earlier Chunk did.
    async fn store(&mut self, chunk: Vec<u8>) -> FsResult<()> {
        self.check_stored().await?;
        let mib = u32::try_from(chunk.len().div_ceil(1024 * 1024)).unwrap_or(u32::MAX);
        let permit = Arc::clone(&self.fs.instance.chunks_in_flight)
            .acquire_many_owned(mib.clamp(1, MIB_IN_FLIGHT))
            .await
            .map_err(|_| FsError::GeneralFailure)?;
        let put = Arc::clone(&self.put);
        let len = chunk.len();
        let upload = self
            .fs
            .with_drive(move |drive| drive.prepare_chunk(&mut lock(&put), len))
            .await?;
        let (instance, put) = (Arc::clone(&self.fs.instance), Arc::clone(&self.put));
        // Spawned, so what reached the Providers is recorded whatever
        // becomes of the request.
        self.storing.push(tokio::task::spawn_blocking(move || {
            // Only the sealed Chunk is kept while it is on its way.
            let sealed = upload.seal(&chunk);
            drop(chunk);
            let done = sealed.run();
            let mut phase = instance.phase();
            let Phase::Unlocked(drive) = &mut *phase else {
                return Err(FsError::Forbidden);
            };
            let recorded = drive.record_chunk(&mut lock(&put), done).map_err(fs_error);
            drop(permit);
            recorded
        }));
        Ok(())
    }

    /// Fails if a Chunk already finished failed, without waiting for the
    /// rest.
    async fn check_stored(&mut self) -> FsResult<()> {
        let (finished, storing) = std::mem::take(&mut self.storing)
            .into_iter()
            .partition(tokio::task::JoinHandle::is_finished);
        self.storing = storing;
        for handle in finished {
            handle.await.unwrap_or(Err(FsError::GeneralFailure))?;
        }
        Ok(())
    }

    /// Waits for every Chunk on its way, returning the Put and the first
    /// failure.
    async fn settle(self) -> (DriveFs, Arc<Mutex<PutInProgress>>, FsResult<()>) {
        let mut result = Ok(());
        for handle in self.storing {
            let stored = handle.await.unwrap_or(Err(FsError::GeneralFailure));
            if result.is_ok() {
                result = stored;
            }
        }
        (self.fs, self.put, result)
    }

    /// Makes the file appear once every Chunk is stored; if one failed, the
    /// Put is given up instead.
    async fn finish(self) -> FsResult<()> {
        let (fs, put, stored) = self.settle().await;
        // Every task is done, so this is the last hold on the Put.
        let put = Arc::into_inner(put)
            .ok_or(FsError::GeneralFailure)?
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        match stored {
            Ok(()) => fs.with_drive(move |drive| drive.finish_put(put)).await,
            Err(e) => {
                fs.with_drive(move |drive| {
                    drive.abandon_put(put);
                    Ok(())
                })
                .await?;
                Err(e)
            }
        }
    }

    /// Gives the Put up once the Chunks on their way are recorded, deleting
    /// them, without waiting.
    fn abandon(self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let (fs, put, _) = self.settle().await;
                if let Some(put) = Arc::into_inner(put) {
                    let put = put.into_inner().unwrap_or_else(PoisonError::into_inner);
                    let _ = fs
                        .with_drive(move |drive| {
                            drive.abandon_put(put);
                            Ok(())
                        })
                        .await;
                }
            });
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DavFile for Upload {
    fn metadata(&'_ mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        let meta: Box<dyn DavMetaData> = Box::new(Meta(Stat::File {
            size: self.written,
            modified: SystemTime::now(),
        }));
        futures_util::future::ready(Ok(meta)).boxed()
    }

    fn write_buf(&'_ mut self, mut buf: Box<dyn Buf + Send>) -> FsFuture<'_, ()> {
        async move {
            while buf.has_remaining() {
                let n = buf.chunk().len();
                self.write(buf.chunk()).await?;
                buf.advance(n);
            }
            Ok(())
        }
        .boxed()
    }

    fn write_bytes(&'_ mut self, buf: Bytes) -> FsFuture<'_, ()> {
        async move { self.write(&buf).await }.boxed()
    }

    fn read_bytes(&'_ mut self, _count: usize) -> FsFuture<'_, Bytes> {
        futures_util::future::ready(Err(FsError::Forbidden)).boxed()
    }

    fn seek(&'_ mut self, _pos: SeekFrom) -> FsFuture<'_, u64> {
        futures_util::future::ready(Err(FsError::NotImplemented)).boxed()
    }

    fn flush(&'_ mut self) -> FsFuture<'_, ()> {
        async move {
            if self.failed {
                return Err(FsError::GeneralFailure);
            }
            if self.put.is_none() {
                return Ok(());
            }
            if !self.chunk.is_empty() {
                self.store_chunk().await?;
            }
            let Some(put) = self.put.take() else {
                return Ok(());
            };
            // Given up on failing, so a later flush must not report it stored.
            self.failed = true;
            put.finish().await?;
            self.failed = false;
            Ok(())
        }
        .boxed()
    }
}

/// A Get on its way out, holding the one Chunk it is reading from. It
/// reads the file as it was when the Get began, though a Put replaces it.
struct Download {
    fs: DriveFs,
    path: String,
    meta: Meta,
    size: u64,
    file: Arc<PinnedFile>,
    position: u64,
    /// The plaintext of the Chunk last fetched, and where it starts.
    chunk: Option<(u64, Bytes)>,
}

impl fmt::Debug for Download {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Download")
            .field("path", &self.path)
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}

impl DavFile for Download {
    fn metadata(&'_ mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        let meta: Box<dyn DavMetaData> = Box::new(self.meta.clone());
        futures_util::future::ready(Ok(meta)).boxed()
    }

    fn write_buf(&'_ mut self, _buf: Box<dyn Buf + Send>) -> FsFuture<'_, ()> {
        futures_util::future::ready(Err(FsError::Forbidden)).boxed()
    }

    fn write_bytes(&'_ mut self, _buf: Bytes) -> FsFuture<'_, ()> {
        futures_util::future::ready(Err(FsError::Forbidden)).boxed()
    }

    /// Up to `count` bytes from the current position, never crossing into
    /// the next Chunk: the client asks again for the rest.
    fn read_bytes(&'_ mut self, count: usize) -> FsFuture<'_, Bytes> {
        async move {
            const C: u64 = CHUNK_SIZE as u64;
            if self.position >= self.size || count == 0 {
                return Ok(Bytes::new());
            }
            let start = self.position / C * C;
            let cached = matches!(&self.chunk, Some((at, _)) if *at == start);
            if !cached {
                let plain = self.fs.fetch_chunk(&self.file, start).await?;
                self.chunk = Some((start, plain));
            }
            let (_, plain) = self.chunk.as_ref().ok_or(FsError::GeneralFailure)?;
            let from =
                usize::try_from(self.position - start).map_err(|_| FsError::GeneralFailure)?;
            let to = plain.len().min(from.saturating_add(count));
            let bytes = plain.slice(from.min(to)..to);
            self.position += bytes.len() as u64;
            Ok(bytes)
        }
        .boxed()
    }

    fn seek(&'_ mut self, pos: SeekFrom) -> FsFuture<'_, u64> {
        let target = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.size.checked_add_signed(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
        };
        let result = target
            .ok_or(FsError::GeneralFailure)
            .inspect(|&n| self.position = n);
        futures_util::future::ready(result).boxed()
    }

    fn flush(&'_ mut self) -> FsFuture<'_, ()> {
        futures_util::future::ready(Ok(())).boxed()
    }
}
