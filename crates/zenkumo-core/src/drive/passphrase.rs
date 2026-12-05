//! Changing the Passphrase (ADR 0003): the Master Key is locked again
//! under the new one, so no Chunk is re-encrypted.

use super::Drive;
use crate::Result;
use crate::crypto::MasterKey;

impl Drive {
    /// Whether `passphrase` is the drive's: [`Error::WrongPassphrase`] if
    /// not.
    ///
    /// [`Error::WrongPassphrase`]: crate::Error::WrongPassphrase
    pub fn check_passphrase(&self, passphrase: &str) -> Result<()> {
        MasterKey::unlock(passphrase, &self.catalog.locked_master_key()?).map(drop)
    }

    /// Locks the Master Key under `new` instead of the `current`
    /// Passphrase, as strongly as before, then stores a fresh Catalog
    /// Snapshot carrying it. Holding the drive unlocked is not enough: a
    /// wrong `current` gives [`Error::WrongPassphrase`] and changes nothing,
    /// so a stolen Sign-in secret can't lock the owner out. A `new` one
    /// that won't do gives [`Error::WeakPassphrase`] (#240). An Instance
    /// that unlocks itself keeps the new one instead (ADR 0014).
    ///
    /// [`Error::WrongPassphrase`]: crate::Error::WrongPassphrase
    /// [`Error::WeakPassphrase`]: crate::Error::WeakPassphrase
    pub fn change_passphrase(&mut self, current: &str, new: &str) -> Result<()> {
        self.check_passphrase(current)?;
        let locked = self.catalog.locked_master_key()?;
        if let Some(weakness) = crate::secret::weakness(new) {
            return Err(crate::Error::WeakPassphrase(weakness));
        }
        let kdf = locked.kdf;
        let locked = self.key.lock(new, kdf)?;
        self.catalog.set_locked_master_key(&locked)?;
        self.keep_changed_passphrase(new)?;
        self.snapshot_after_change();
        Ok(())
    }
}
