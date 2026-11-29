//! Downloads from the Virtual Drive to this computer (#164) and uploads to
//! it (#165), each on a thread of its own, and the list the transfer panel
//! shows.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use zenkumo_instance::files::Kind;
use zenkumo_instance::{Client, ClientError};

use crate::files::{child, kept_both};

/// How far a transfer has got, shared between its thread and the window.
#[derive(Debug, Default)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    /// Bytes moved so far.
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// Bytes to move in all, once known.
    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// Asks the transfer to stop, and undo what it has done.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// Why a transfer stopped before the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stopped {
    Cancelled,
    /// Said in words for the transfer panel.
    Failed(String),
}

/// One thing a download does, in order.
enum Step {
    Folder(PathBuf),
    File {
        remote: String,
        local: PathBuf,
        size: u64,
    },
}

/// Downloads the file or folder at `remote` on the drive to `to` on this
/// computer; a folder comes down with everything in it. A file already at
/// `to` is replaced only once the download is whole. Stopped, it leaves
/// nothing behind.
pub fn download(
    client: &Client,
    remote: &str,
    kind: Kind,
    to: &Path,
    progress: &Progress,
) -> Result<(), Stopped> {
    let mut steps = Vec::new();
    plan(client, remote, kind, to, progress, &mut steps)?;
    let total = steps
        .iter()
        .map(|s| match s {
            Step::File { size, .. } => *size,
            Step::Folder(_) => 0,
        })
        .sum();
    progress.total.store(total, Ordering::Relaxed);

    let mut made: Vec<PathBuf> = Vec::new();
    let result = steps.iter().try_for_each(|step| match step {
        Step::Folder(local) => {
            stop_if_cancelled(progress)?;
            fs::create_dir(local).map_err(|e| disk(local, &e))?;
            made.push(local.clone());
            Ok(())
        }
        Step::File { remote, local, .. } => {
            fetch(client, remote, local, progress)?;
            made.push(local.clone());
            Ok(())
        }
    });
    if result.is_err() {
        // Files first, then the folders they were in.
        for path in made.iter().rev() {
            let _ = fs::remove_file(path).or_else(|_| fs::remove_dir(path));
        }
    }
    result
}

/// Lists what a download of `remote` does, walking a folder's tree.
fn plan(
    client: &Client,
    remote: &str,
    kind: Kind,
    to: &Path,
    progress: &Progress,
    steps: &mut Vec<Step>,
) -> Result<(), Stopped> {
    stop_if_cancelled(progress)?;
    match kind {
        Kind::File => {
            // The size comes when the file is read; a listing has it too,
            // but a single file is not listed first.
            steps.push(Step::File {
                remote: remote.to_owned(),
                local: to.to_owned(),
                size: 0,
            });
        }
        Kind::Folder => {
            steps.push(Step::Folder(to.to_owned()));
            for entry in client.list(remote).map_err(|e| failed(remote, &e))? {
                let inner = child(remote, &entry.name);
                let local = to.join(&entry.name);
                match entry.kind {
                    Kind::Folder => plan(client, &inner, Kind::Folder, &local, progress, steps)?,
                    Kind::File => steps.push(Step::File {
                        remote: inner,
                        local,
                        size: entry.size,
                    }),
                }
            }
        }
    }
    Ok(())
}

/// Reads the file at `remote` into `local`, by way of a partial file next
/// to it that takes its name once whole.
fn fetch(client: &Client, remote: &str, local: &Path, progress: &Progress) -> Result<(), Stopped> {
    stop_if_cancelled(progress)?;
    let mut reader = client.read(remote).map_err(|e| failed(remote, &e))?;
    let size = reader.size();
    // A single file's size is known only now.
    if progress.total() < progress.done() + size {
        progress
            .total
            .store(progress.done() + size, Ordering::Relaxed);
    }
    let part = partial(local);
    let result = (|| {
        let mut out = File::create(&part).map_err(|e| disk(&part, &e))?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut got = 0u64;
        loop {
            stop_if_cancelled(progress)?;
            let n = reader
                .read(&mut buf)
                .map_err(|e| Stopped::Failed(format!("the download of {remote} broke off: {e}")))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| disk(&part, &e))?;
            got += n as u64;
            progress.done.fetch_add(n as u64, Ordering::Relaxed);
        }
        if got != size {
            return Err(Stopped::Failed(format!(
                "the download of {remote} broke off after {got} of {size} bytes"
            )));
        }
        out.sync_all().map_err(|e| disk(&part, &e))?;
        drop(out);
        fs::rename(&part, local).map_err(|e| disk(local, &e))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// One thing an upload does, in order.
enum Up {
    Folder(String),
    File {
        local: PathBuf,
        remote: String,
        size: u64,
    },
}

/// Uploads the file or folder at `from` on this computer into `folder` on
/// the drive as `name`; a folder goes up with everything in it. Anything
/// already at `name` is replaced: a file once the new one is whole, a
/// folder before the upload starts. Stopped, it leaves nothing of itself
/// on the drive.
pub fn upload(
    client: &Client,
    from: &Path,
    folder: &str,
    name: &str,
    progress: &Arc<Progress>,
) -> Result<(), Stopped> {
    let remote = child(folder, name);
    let mut steps = Vec::new();
    plan_up(from, &remote, &mut steps)?;
    let total = steps
        .iter()
        .map(|s| match s {
            Up::File { size, .. } => *size,
            Up::Folder(_) => 0,
        })
        .sum();
    progress.total.store(total, Ordering::Relaxed);

    let is_folder = matches!(steps.first(), Some(Up::Folder(_)));
    let there = client
        .list(folder)
        .map_err(|e| failed(folder, &e))?
        .into_iter()
        .find(|e| e.name == name)
        .map(|e| e.kind);
    // A file is replaced by writing over it; anything else must go first.
    if there.is_some_and(|kind| kind == Kind::Folder || is_folder) {
        stop_if_cancelled(progress)?;
        client.delete(&remote).map_err(|e| failed(&remote, &e))?;
    }

    let result = steps.iter().try_for_each(|step| {
        stop_if_cancelled(progress)?;
        match step {
            Up::Folder(remote) => client.make_folder(remote).map_err(|e| failed(remote, &e)),
            Up::File {
                local,
                remote,
                size,
            } => send(client, local, remote, *size, progress),
        }
    });
    if result.is_err() && is_folder {
        // A file cut off is never stored; a folder made stays until deleted.
        let _ = client.delete(&remote);
    }
    result
}

/// Lists what an upload of `from` does, walking a folder's tree.
fn plan_up(from: &Path, remote: &str, steps: &mut Vec<Up>) -> Result<(), Stopped> {
    let meta = fs::metadata(from).map_err(|e| unreadable(from, &e))?;
    if meta.is_dir() {
        steps.push(Up::Folder(remote.to_owned()));
        let mut entries: Vec<_> = fs::read_dir(from)
            .map_err(|e| unreadable(from, &e))?
            .collect::<Result<_, _>>()
            .map_err(|e| unreadable(from, &e))?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return Err(Stopped::Failed(format!(
                    "{} has a name the drive cannot take",
                    entry.path().display()
                )));
            };
            plan_up(&entry.path(), &child(remote, name), steps)?;
        }
    } else {
        steps.push(Up::File {
            local: from.to_owned(),
            remote: remote.to_owned(),
            size: meta.len(),
        });
    }
    Ok(())
}

/// Writes the local file to `remote`, counting what goes and stopping when
/// cancelled.
fn send(
    client: &Client,
    local: &Path,
    remote: &str,
    size: u64,
    progress: &Arc<Progress>,
) -> Result<(), Stopped> {
    let file = File::open(local).map_err(|e| unreadable(local, &e))?;
    let body = Counted {
        file: file.take(size),
        progress: progress.clone(),
    };
    client.write(remote, body, size).map_err(|e| {
        if progress.is_cancelled() {
            Stopped::Cancelled
        } else {
            failed(remote, &e)
        }
    })
}

/// A local file read for an upload, its bytes counted as they go.
struct Counted {
    file: std::io::Take<File>,
    progress: Arc<Progress>,
}

impl Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.progress.is_cancelled() {
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.file.read(buf)?;
        self.progress.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

fn unreadable(path: &Path, error: &std::io::Error) -> Stopped {
    Stopped::Failed(format!("cannot read {}: {error}", path.display()))
}

/// Where `local` is written until it is whole: `notes.txt.part`.
fn partial(local: &Path) -> PathBuf {
    let mut name = local.file_name().unwrap_or_default().to_owned();
    name.push(".part");
    local.with_file_name(name)
}

/// A path in `dir` for `name` that nothing has yet: `name` itself, or
/// `name (1)`, `name (2)` and so on.
#[must_use]
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.join(name);
    let mut n = 1;
    while path.symlink_metadata().is_ok() {
        path = dir.join(kept_both(name, n));
        n += 1;
    }
    path
}

fn stop_if_cancelled(progress: &Progress) -> Result<(), Stopped> {
    if progress.is_cancelled() {
        Err(Stopped::Cancelled)
    } else {
        Ok(())
    }
}

fn failed(remote: &str, error: &ClientError) -> Stopped {
    Stopped::Failed(match error {
        ClientError::NotFound(_) => {
            format!("{remote} is no longer on the drive")
        }
        // Not about this file: about the drive.
        e @ ClientError::NoRoom => e.to_string(),
        e => format!("{remote}: {e}"),
    })
}

fn disk(path: &Path, error: &std::io::Error) -> Stopped {
    Stopped::Failed(format!("cannot write {}: {error}", path.display()))
}

/// Where a transfer is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Running,
    Done,
    Cancelled,
    Failed(String),
}

/// One row of the transfer panel.
#[derive(Debug)]
pub struct Transfer {
    pub id: u64,
    /// The file or folder moved, as the user knows it.
    pub name: String,
    pub progress: Arc<Progress>,
    pub state: State,
}

/// The transfers of this run of the app, oldest first.
#[derive(Debug, Default)]
pub struct Transfers {
    list: Vec<Transfer>,
    next: u64,
}

impl Transfers {
    /// A new running transfer of `name`: its id, and the progress its
    /// thread reports to.
    pub fn add(&mut self, name: &str) -> (u64, Arc<Progress>) {
        let id = self.next;
        self.next += 1;
        let progress = Arc::new(Progress::default());
        self.list.push(Transfer {
            id,
            name: name.to_owned(),
            progress: progress.clone(),
            state: State::Running,
        });
        (id, progress)
    }

    /// Records how the transfer `id` ended.
    pub fn finish(&mut self, id: u64, result: Result<(), Stopped>) {
        if let Some(t) = self.list.iter_mut().find(|t| t.id == id) {
            t.state = match result {
                Ok(()) => State::Done,
                Err(Stopped::Cancelled) => State::Cancelled,
                Err(Stopped::Failed(why)) => State::Failed(why),
            };
        }
    }

    /// Asks the transfer `id` to stop.
    pub fn cancel(&self, id: u64) {
        if let Some(t) = self.list.iter().find(|t| t.id == id) {
            t.progress.cancel();
        }
    }

    /// Asks every running transfer to stop.
    pub fn cancel_all(&self) {
        for t in self.list.iter().filter(|t| t.state == State::Running) {
            t.progress.cancel();
        }
    }

    /// How many are still running.
    #[must_use]
    pub fn running(&self) -> usize {
        self.list
            .iter()
            .filter(|t| t.state == State::Running)
            .count()
    }

    /// `Transfers: 2 of 5 done`, or nothing when there are none.
    #[must_use]
    pub fn summary(&self) -> Option<String> {
        if self.list.is_empty() {
            return None;
        }
        let done = self.list.len() - self.running();
        Some(format!("Transfers: {done} of {} done", self.list.len()))
    }

    /// Forgets the transfers that have ended.
    pub fn clear_finished(&mut self) {
        self.list.retain(|t| t.state == State::Running);
    }

    pub fn iter(&self) -> impl Iterator<Item = &Transfer> {
        self.list.iter()
    }
}
