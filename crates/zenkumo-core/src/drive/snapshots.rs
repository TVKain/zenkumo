//! Catalog Snapshots on every Storage Account, and restoring the Virtual
//! Drive from one of them when the local Catalog is lost (ADR 0003).

use std::fs;
use std::path::Path;

use super::accounts::Ownership;
use super::{CATALOG_FILE, Drive, accounts};
use crate::catalog::Catalog;
use crate::crypto::{MasterKey, random_id};
use crate::owner_marker;
use crate::provider::{Connect, Login, connect};
use crate::snapshot;
use crate::{Error, Result};

/// What `zenkumo restore` needs: the Passphrase, and the login of any one
/// Storage Account.
pub struct RestoreOptions {
    pub passphrase: String,
    pub login: Login,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// Catalog Snapshots passed over because they could not be read.
    pub snapshots_skipped: u64,
    /// Storage Accounts that could not be taken over yet; each is taken over
    /// the next time it is reachable.
    pub not_taken_over: Vec<String>,
}

impl Drive {
    /// Uploads a fresh Catalog Snapshot to every Storage Account this
    /// Instance owns. Fails, naming them, if any could not store it; those
    /// that did keep it.
    pub fn snapshot(&mut self) -> Result<()> {
        self.reclaim_storage_accounts()?;
        let seq = self.catalog.next_snapshot_seq()?;
        let catalog = self.catalog.dump()?;
        let sealed = snapshot::seal(&self.key, &self.catalog.locked_master_key()?, seq, &catalog);
        let mut failed = Vec::new();
        for account in &self.accounts {
            let stored = match account.ownership(&self.instance_id) {
                Ownership::Ours => account.provider().and_then(|p| sealed.upload(p)).is_ok(),
                Ownership::Unavailable => false,
                Ownership::TakenOver | Ownership::Lost => true,
            };
            if !stored {
                failed.push(account.name().to_owned());
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(Error::SnapshotNotStored { accounts: failed })
        }
    }

    /// Records a change to the Catalog by uploading a fresh Catalog
    /// Snapshot. A failure does not undo the change; it is kept for
    /// [`Drive::snapshot_problem`].
    pub(super) fn changed(&mut self) {
        self.snapshot_problem = self.snapshot().err();
    }

    /// Why the Catalog Snapshot after the last change could not be stored
    /// everywhere, if it could not.
    #[must_use]
    pub fn snapshot_problem(&self) -> Option<&Error> {
        self.snapshot_problem.as_ref()
    }

    /// Rebuilds the Virtual Drive in `home` from the newest readable Catalog
    /// Snapshot on one Storage Account, then takes over every Storage
    /// Account as a new Zenkumo Instance.
    pub fn restore(home: &Path, options: &RestoreOptions) -> Result<(Drive, RestoreReport)> {
        let catalog_file = home.join(CATALOG_FILE);
        if catalog_file.exists() {
            return Err(Error::AlreadyInitialised(home.display().to_string()));
        }
        let login = options.login.clone().absolutise()?;
        let provider = connect(&login, Connect::ExistingOnly)?;
        let found = snapshot::find(&*provider)?;
        let mut report = RestoreReport {
            snapshots_skipped: found.unreadable,
            not_taken_over: Vec::new(),
        };
        let mut wrong_passphrase = false;
        for header in found.headers {
            let key = match MasterKey::unlock(&options.passphrase, &header.locked_master_key) {
                Ok(key) => key,
                Err(Error::WrongPassphrase) => {
                    wrong_passphrase = true;
                    report.snapshots_skipped += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let Some(bytes) = snapshot::download(&*provider, &key, &header)? else {
                report.snapshots_skipped += 1;
                continue;
            };
            fs::create_dir_all(home)?;
            let partial = home.join(format!("{CATALOG_FILE}.restoring"));
            fs::write(&partial, bytes)?;
            fs::rename(&partial, &catalog_file)?;
            // A snapshot that decrypts was written by Zenkumo, so a Catalog
            // that will not open (one from a newer version, say) is an
            // error to report, not corruption to skip.
            let restored = Self::take_over_restored(&catalog_file, key);
            if restored.is_err() {
                let _ = fs::remove_file(&catalog_file);
            }
            let drive = restored?;
            report.not_taken_over = drive.pending_reclaim_names()?;
            return Ok((drive, report));
        }
        Err(if wrong_passphrase {
            Error::WrongPassphrase
        } else {
            Error::NoCatalogSnapshot
        })
    }

    /// Opens a just-restored Catalog as a new Zenkumo Instance and takes
    /// over every Storage Account it can reach.
    fn take_over_restored(catalog_file: &Path, key: MasterKey) -> Result<Drive> {
        let mut catalog = Catalog::open(catalog_file)?;
        catalog.take_over(&random_id())?;
        let accounts = accounts::load(&catalog, &key)?;
        let mut drive = Drive {
            instance_id: catalog.instance_id()?,
            catalog,
            key,
            accounts,
            snapshot_problem: None,
        };
        drive.changed();
        Ok(drive)
    }

    /// Takes over each Storage Account still waiting for it after a
    /// restore, if it is reachable and still names the Instance this one was
    /// restored from. One another Instance has taken since is left alone.
    pub(super) fn reclaim_storage_accounts(&mut self) -> Result<()> {
        for (account_id, from_instance) in self.catalog.pending_reclaims()? {
            let Some(account) = self.accounts.iter().find(|a| a.id == account_id) else {
                continue;
            };
            let Ok(provider) = account.provider() else {
                continue;
            };
            match owner_marker::read(provider) {
                Ok(owner) if owner.is(&from_instance, account.uid()) => {
                    if owner_marker::write(provider, &self.instance_id, account.uid()).is_ok() {
                        self.catalog.reclaimed(account_id)?;
                    }
                }
                // Someone else's now, or no one's: not ours to take.
                Ok(_) => self.catalog.reclaimed(account_id)?,
                Err(_) => {}
            }
        }
        Ok(())
    }

    fn pending_reclaim_names(&self) -> Result<Vec<String>> {
        let pending = self.catalog.pending_reclaims()?;
        Ok(self
            .accounts
            .iter()
            .filter(|a| pending.iter().any(|(id, _)| *id == a.id))
            .map(|a| a.name().to_owned())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::KdfCost;
    use crate::provider::LocalDirProvider;

    #[test]
    fn a_snapshot_that_is_not_a_catalog_fails_the_restore_and_leaves_nothing() {
        let tmp = tempfile::TempDir::new().unwrap();
        let account = tmp.path().join("a");
        let (key, locked) = MasterKey::generate("pw", KdfCost::Testing).unwrap();
        snapshot::seal(&key, &locked, 1, b"not a Catalog")
            .upload(&LocalDirProvider::create(&account).unwrap())
            .unwrap();
        let home = tmp.path().join("home");

        let restored = Drive::restore(
            &home,
            &RestoreOptions {
                passphrase: "pw".into(),
                login: Login::LocalDir { path: account },
            },
        );

        assert!(restored.is_err());
        assert!(!home.join(CATALOG_FILE).exists());
    }
}
