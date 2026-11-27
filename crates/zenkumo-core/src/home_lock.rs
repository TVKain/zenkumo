//! Who may write to a Virtual Drive's home: while an Instance serves it, the
//! Instance is the only writer of the Catalog (ADR 0007).
//!
//! The Instance holds an exclusive OS lock on a file in the home, and a
//! local writer a shared one, each for as long as it runs. The OS lets go
//! of a lock when its process ends, so a crashed Instance never leaves the
//! home stuck.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::Path;

use crate::error::{Error, Result};

const LOCK_FILE: &str = "serve.lock";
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
    _lock: Option<File>,
}

impl ServingLock {
    /// Claims `home` for an Instance reachable at `url`. Fails if an Instance
    /// already serves it or a local command is writing to it.
    pub fn claim(home: &Path, url: &str) -> Result<ServingLock> {
        if !home.exists() {
            return Err(Error::NotInitialised(home.display().to_string()));
        }
        let lock = open(home)?;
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
    /// one serves it. A home that does not exist yet needs no lock.
    pub fn claim(home: &Path) -> Result<LocalWriteLock> {
        if !home.exists() {
            return Ok(LocalWriteLock { _lock: None });
        }
        let lock = open(home)?;
        match lock.try_lock_shared() {
            Ok(()) => Ok(LocalWriteLock { _lock: Some(lock) }),
            Err(TryLockError::WouldBlock) => {
                let url = fs::read_to_string(home.join(URL_FILE))
                    .unwrap_or_else(|_| "an unknown address".to_owned());
                Err(Error::Served(url))
            }
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }
}

fn open(home: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(LOCK_FILE))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_served_home_refuses_local_writers_and_a_second_instance() {
        let home = tempfile::tempdir().unwrap();
        let serving = ServingLock::claim(home.path(), "http://box:7878").unwrap();
        assert!(matches!(
            LocalWriteLock::claim(home.path()),
            Err(Error::Served(url)) if url == "http://box:7878"
        ));
        assert!(matches!(
            ServingLock::claim(home.path(), "http://other"),
            Err(Error::HomeInUse(_))
        ));
        drop(serving);
        LocalWriteLock::claim(home.path()).unwrap();
    }

    #[test]
    fn local_writers_share_a_home_but_keep_an_instance_out() {
        let home = tempfile::tempdir().unwrap();
        let a = LocalWriteLock::claim(home.path()).unwrap();
        let b = LocalWriteLock::claim(home.path()).unwrap();
        assert!(matches!(
            ServingLock::claim(home.path(), "http://box"),
            Err(Error::HomeInUse(_))
        ));
        drop((a, b));
        ServingLock::claim(home.path(), "http://box").unwrap();
    }
}
