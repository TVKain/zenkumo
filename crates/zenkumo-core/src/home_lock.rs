//! Who may write to a Virtual Drive's home: while an Instance serves it, the
//! Instance is the only writer of the Catalog (ADR 0007).
//!
//! The Instance holds an exclusive OS lock on a file in the home, and a
//! local writer a shared one, each for as long as it runs. Local writers
//! also take turns, through an exclusive lock on a second file: one could
//! otherwise delete as garbage a blob another is still uploading (#88). The
//! OS lets go of a lock when its process ends, so a crashed command never
//! leaves the home stuck.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::Path;

use crate::error::{Error, Result};

const LOCK_FILE: &str = "serve.lock";
/// Held by the one local command writing to the home.
const WRITE_LOCK_FILE: &str = "write.lock";
/// Where the serving Instance can be reached, for the refusal message. Kept
/// apart from the lock file, which some systems will not let others read.
const URL_FILE: &str = "serve.url";

/// Held by an Instance while it serves a home.
#[derive(Debug)]
pub struct ServingLock {
    _lock: File,
}

/// Held by a local command while it writes to a home.
#[derive(Debug)]
pub struct LocalWriteLock {
    _locks: Option<(File, File)>,
}

impl ServingLock {
    /// Claims `home` for an Instance reachable at `url`. Fails if an Instance
    /// already serves it or a local command is writing to it.
    pub fn claim(home: &Path, url: &str) -> Result<ServingLock> {
        if !home.exists() {
            return Err(Error::NotInitialised(home.display().to_string()));
        }
        let lock = open(home, LOCK_FILE)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(Error::HomeInUse(home.display().to_string()));
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        fs::write(home.join(URL_FILE), url)?;
        Ok(ServingLock { _lock: lock })
    }
}

impl LocalWriteLock {
    /// Claims `home` for a local write. Fails, naming the Instance, while
    /// one serves it. While another local command writes to it, calls
    /// `waiting` and waits for that command to finish. A home that does not
    /// exist yet needs no lock.
    pub fn claim(home: &Path, waiting: impl FnOnce()) -> Result<LocalWriteLock> {
        if !home.exists() {
            return Ok(LocalWriteLock { _locks: None });
        }
        let serve = open(home, LOCK_FILE)?;
        match serve.try_lock_shared() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let url = fs::read_to_string(home.join(URL_FILE))
                    .unwrap_or_else(|_| "an unknown address".to_owned());
                return Err(Error::Served(url));
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        let write = open(home, WRITE_LOCK_FILE)?;
        match write.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                waiting();
                write.lock()?;
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        Ok(LocalWriteLock {
            _locks: Some((serve, write)),
        })
    }
}

fn open(home: &Path, name: &str) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(name))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_served_home_refuses_local_writers_and_a_second_instance() {
        let home = tempfile::tempdir().unwrap();
        let serving = ServingLock::claim(home.path(), "http://box:7878").unwrap();
        assert!(matches!(
            LocalWriteLock::claim(home.path(), || panic!("waited")),
            Err(Error::Served(url)) if url == "http://box:7878"
        ));
        assert!(matches!(
            ServingLock::claim(home.path(), "http://other"),
            Err(Error::HomeInUse(_))
        ));
        drop(serving);
        LocalWriteLock::claim(home.path(), || panic!("waited")).unwrap();
    }

    #[test]
    fn local_writers_take_turns_and_keep_an_instance_out() {
        let home = tempfile::tempdir().unwrap();
        let first = LocalWriteLock::claim(home.path(), || panic!("waited")).unwrap();
        let (waiting, waited) = std::sync::mpsc::channel();
        let path = home.path().to_owned();
        let second = std::thread::spawn(move || {
            LocalWriteLock::claim(&path, || waiting.send(()).unwrap()).unwrap()
        });
        waited.recv().unwrap();
        assert!(!second.is_finished(), "the second writer did not wait");
        assert!(matches!(
            ServingLock::claim(home.path(), "http://box"),
            Err(Error::HomeInUse(_))
        ));
        drop(first);
        let second = second.join().unwrap();
        assert!(matches!(
            ServingLock::claim(home.path(), "http://box"),
            Err(Error::HomeInUse(_))
        ));
        drop(second);
        ServingLock::claim(home.path(), "http://box").unwrap();
    }
}
