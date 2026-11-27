//! Changing the Passphrase (ADR 0003): the Master Key is locked again
//! under the new one, so no Chunk is re-encrypted.

use super::Drive;
use crate::{Error, Result};

impl Drive {
    /// Locks the Master Key under `new` instead of the current Passphrase,
    /// then stores a fresh Catalog Snapshot carrying it.
    pub fn change_passphrase(&mut self, new: &str) -> Result<()> {
        if new.is_empty() {
            return Err(Error::EmptyPassphrase);
        }
        let locked = self.key.lock(new, &self.catalog.locked_master_key()?)?;
        self.catalog.set_locked_master_key(&locked)?;
        self.snapshot_after_change();
        Ok(())
    }
}
