//! Catalog Snapshots on every Storage Account, and restoring the Virtual
//! Drive from one of them when the local Catalog is lost (ADR 0003).

use std::fs;
use std::path::Path;

use super::accounts::Ownership;
use super::{CATALOG_FILE, Drive, accounts};
use crate::catalog::{Catalog, PendingTakeover};
use crate::crypto::{LockedMasterKey, MasterKey, random_id};
use crate::owner_marker;
use crate::provider::{Connect, Login, Provider, connect};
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
        self.take_over_pending_storage_accounts()?;
        let seq = self.catalog.next_snapshot_seq()?;
        let catalog = self.catalog.serialize()?;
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
    pub(super) fn snapshot_after_change(&mut self) {
        self.snapshot_problem = self.snapshot().err();
    }

    /// Why the Catalog Snapshot after the last change could not be stored
    /// everywhere, if it could not.
    #[must_use]
    pub fn snapshot_problem(&self) -> Option<&Error> {
        self.snapshot_problem.as_ref()
    }

    /// Rebuilds the Virtual Drive in `home` from the newest readable Catalog
    /// Snapshot, then takes over every Storage Account as a new Zenkumo
    /// Instance. The search starts on one Storage Account, then moves to any
    /// other account the snapshot names that holds a newer one, so an
    /// account that missed recent changes does not roll the drive back.
    pub fn restore(home: &Path, options: &RestoreOptions) -> Result<(Drive, RestoreReport)> {
        let catalog_file = home.join(CATALOG_FILE);
        if catalog_file.exists() {
            return Err(Error::AlreadyInitialised(home.display().to_string()));
        }
        let login = options.login.clone().absolutise()?;
        let provider = connect(&login, Connect::ExistingOnly)?;
        let mut search = Search::new(&options.passphrase);
        let Some(mut newest) = search.newest(&*provider, None)? else {
            return Err(search.failure());
        };
        // Already searched; known by the uid its Owner Marker records.
        let searched = match owner_marker::read(&*provider) {
            Ok(owner_marker::Owner::Instance { account_uid, .. }) => Some(account_uid),
            _ => None,
        };
        fs::create_dir_all(home)?;
        let partial = home.join(format!("{CATALOG_FILE}.restoring"));
        // A snapshot that decrypts was written by Zenkumo, so a Catalog that
        // will not open (one from a newer version, say) is an error to
        // report, not corruption to skip.
        let restored = (|| -> Result<Catalog> {
            loop {
                fs::write(&partial, &newest.catalog)?;
                let catalog = Catalog::open(&partial)?;
                let accounts = accounts::load(&catalog, &newest.key)?;
                let mut newer = None;
                for account in &accounts {
                    if searched.as_deref() == Some(account.uid()) {
                        continue;
                    }
                    let Ok(provider) = account.provider() else {
                        continue;
                    };
                    if let Ok(Some(found)) = search.newest(provider, Some(&newest)) {
                        newer = Some(found);
                        break;
                    }
                }
                match newer {
                    Some(found) => newest = found,
                    None if search.passphrase_changed => return Err(Error::PassphraseChanged),
                    None => return Ok(catalog),
                }
            }
        })();
        let restored = restored.and_then(|mut catalog| {
            // Become a new Instance before the Catalog is in place, so it is
            // never found still claiming to be the Instance it came from.
            catalog.take_over(&random_id())?;
            drop(catalog);
            fs::rename(&partial, &catalog_file)?;
            let mut drive = Drive::over(Catalog::open(&catalog_file)?, newest.key)?;
            drive.snapshot_after_change();
            Ok(drive)
        });
        let _ = fs::remove_file(&partial);
        if restored.is_err() {
            let _ = fs::remove_file(&catalog_file);
        }
        let drive = restored?;
        let report = RestoreReport {
            snapshots_skipped: search.skipped,
            not_taken_over: drive.pending_takeover_names()?,
        };
        Ok((drive, report))
    }

    /// Takes over each Storage Account still waiting for it after a
    /// restore, if it is reachable and still names the Instance this one was
    /// restored from. One another Instance has taken since is left alone.
    ///
    /// The Catalog Snapshots the old Instance left there are removed, so a
    /// later restore cannot mistake them for this drive's. Returns whether
    /// any account was taken over.
    pub(super) fn take_over_pending_storage_accounts(&mut self) -> Result<bool> {
        let mut any = false;
        for PendingTakeover {
            account_id,
            from_instance,
        } in self.catalog.pending_takeovers()?
        {
            let Some(account) = self.accounts.iter().find(|a| a.id == account_id) else {
                continue;
            };
            let Ok(provider) = account.provider() else {
                continue;
            };
            match owner_marker::read(provider) {
                Ok(owner) if owner.is(&from_instance, account.uid()) => {
                    if owner_marker::write(provider, &self.instance_id, account.uid()).is_ok()
                        && snapshot::remove_all(provider).is_ok()
                    {
                        self.catalog.taken_over(account_id)?;
                        any = true;
                    }
                }
                // Someone else's now, or no one's: not ours to take.
                Ok(_) => self.catalog.taken_over(account_id)?,
                Err(_) => {}
            }
        }
        Ok(any)
    }

    fn pending_takeover_names(&self) -> Result<Vec<String>> {
        let pending = self.catalog.pending_takeovers()?;
        Ok(self
            .accounts
            .iter()
            .filter(|a| pending.iter().any(|p| p.account_id == a.id))
            .map(|a| a.name().to_owned())
            .collect())
    }
}

/// A Catalog Snapshot that decrypted, with the Master Key that opened it.
struct Restorable {
    seq: u64,
    locked: LockedMasterKey,
    key: MasterKey,
    catalog: Vec<u8>,
}

/// The hunt for the newest readable Catalog Snapshot across Storage
/// Accounts, counting what it has to pass over.
struct Search<'a> {
    passphrase: &'a str,
    skipped: u64,
    /// Every snapshot passed over so far failed only to unlock.
    only_wrong_passphrase: bool,
    /// A snapshot newer than the one found is locked under another
    /// Passphrase: this one was changed since.
    passphrase_changed: bool,
}

impl<'a> Search<'a> {
    fn new(passphrase: &'a str) -> Self {
        Search {
            passphrase,
            skipped: 0,
            only_wrong_passphrase: true,
            passphrase_changed: false,
        }
    }

    /// The newest snapshot on `provider` that decrypts and, if `than` is
    /// given, is newer than it. Every one must open with the Passphrase:
    /// a stale snapshot never leads to a newer one locked under another.
    fn newest(
        &mut self,
        provider: &dyn Provider,
        than: Option<&Restorable>,
    ) -> Result<Option<Restorable>> {
        let found = snapshot::find(provider)?;
        self.pass_over(found.unreadable_slots, false);
        for header in found.headers {
            if than.is_some_and(|t| header.seq <= t.seq) {
                break;
            }
            let key = match than {
                // Same lock, same Passphrase: no need to derive the key again.
                Some(t) if t.locked == header.locked_master_key => t.key.clone(),
                _ => match MasterKey::unlock(self.passphrase, &header.locked_master_key) {
                    Ok(key) => key,
                    Err(e) => {
                        let wrong = matches!(e, Error::WrongPassphrase);
                        self.passphrase_changed |= wrong && than.is_some();
                        self.pass_over(1, wrong);
                        continue;
                    }
                },
            };
            match snapshot::download(provider, &key, &header)? {
                Some(catalog) => {
                    return Ok(Some(Restorable {
                        seq: header.seq,
                        locked: header.locked_master_key,
                        key,
                        catalog,
                    }));
                }
                None => self.pass_over(1, false),
            }
        }
        Ok(None)
    }

    fn pass_over(&mut self, snapshots: u64, wrong_passphrase: bool) {
        self.skipped += snapshots;
        if snapshots > 0 && !wrong_passphrase {
            self.only_wrong_passphrase = false;
        }
    }

    /// Why nothing could be restored.
    fn failure(&self) -> Error {
        if self.skipped > 0 && self.only_wrong_passphrase {
            Error::WrongPassphrase
        } else {
            Error::NoCatalogSnapshot
        }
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
