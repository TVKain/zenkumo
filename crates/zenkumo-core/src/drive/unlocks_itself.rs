//! An Instance that unlocks itself (ADR 0014): when its Owner opts in, the
//! Passphrase is kept in a file in the Instance's own folder that only it
//! can read, and the Instance unlocks with it at every start. Off unless
//! chosen: whoever takes the box then has every file.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::Drive;
use super::users::LockedDrive;
use crate::Result;

/// The file in the home the kept Passphrase is in.
const KEPT: &str = "unlock-passphrase";

fn kept(home: &Path) -> PathBuf {
    home.join(KEPT)
}

/// Keeps `passphrase` in the home, readable by this user only. Written
/// beside the file and renamed over it, so it is never half there.
fn keep(home: &Path, passphrase: &str) -> io::Result<()> {
    let new = home.join(format!("{KEPT}.new"));
    // A leftover could carry wider permissions than `mode` asks for.
    match fs::remove_file(&new) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&new)?;
    file.write_all(passphrase.as_bytes())?;
    file.sync_all()?;
    fs::rename(&new, kept(home))
}

impl Drive {
    /// Whether the Instance unlocks itself at every start.
    #[must_use]
    pub fn unlocks_itself(&self) -> bool {
        kept(&self.home).exists()
    }

    /// Keeps the Passphrase so the Instance unlocks itself at every start,
    /// or, with `None`, forgets it. A wrong Passphrase gives
    /// [`Error::WrongPassphrase`] and changes nothing.
    ///
    /// [`Error::WrongPassphrase`]: crate::Error::WrongPassphrase
    pub fn unlock_itself(&self, passphrase: Option<&str>) -> Result<()> {
        match passphrase {
            Some(passphrase) => {
                self.check_passphrase(passphrase)?;
                keep(&self.home, passphrase)?;
            }
            None => match fs::remove_file(kept(&self.home)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
        }
        Ok(())
    }

    /// After the Passphrase changed: the kept one, if any, follows it.
    pub(super) fn keep_changed_passphrase(&self, passphrase: &str) -> Result<()> {
        if self.unlocks_itself() {
            keep(&self.home, passphrase)?;
        }
        Ok(())
    }
}

impl LockedDrive {
    /// The Passphrase kept to unlock with at start, if the Owner chose so.
    pub fn kept_passphrase(&self) -> Result<Option<String>> {
        match fs::read_to_string(kept(self.home())) {
            Ok(passphrase) => Ok(Some(passphrase)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}
