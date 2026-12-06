//! Catalog Snapshots on every Storage Account, and restoring the Virtual
//! Drive from one of them when the local Catalog is lost (ADR 0003).

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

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

/// When a Drive with deferred snapshots stores one: once changes have
/// stopped for `quiet`, or `at_most` after the first unsnapshotted change
/// while they keep coming.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotSchedule {
    pub quiet: Duration,
    pub at_most: Duration,
}

impl Default for SnapshotSchedule {
    fn default() -> Self {
        SnapshotSchedule {
            quiet: Duration::from_secs(30),
            at_most: Duration::from_mins(5),
        }
    }
}

/// Changes made since the last Catalog Snapshot: when the first and the
/// latest were made.
#[derive(Debug, Clone, Copy)]
pub(super) struct Unsnapshotted {
    first: Instant,
    latest: Instant,
}

impl Drive {
    /// From now on, changes do not each store a Catalog Snapshot: they are
    /// batched, and stored by [`Drive::snapshot_if_due`] or
    /// [`Drive::snapshot_pending`]. For a long-running Instance.
    pub fn defer_snapshots(&mut self) {
        self.defer_snapshots = true;
    }

    /// Stores a Catalog Snapshot if changes are waiting for one and
    /// `schedule` says it is time. Returns whether it did.
    pub fn snapshot_if_due(&mut self, schedule: &SnapshotSchedule, now: Instant) -> bool {
        let due = self.unsnapshotted.is_some_and(|u| {
            now.saturating_duration_since(u.latest) >= schedule.quiet
                || now.saturating_duration_since(u.first) >= schedule.at_most
        });
        if due {
            self.snapshot_problem = self.snapshot().err();
        }
        due
    }

    /// Stores a Catalog Snapshot if any change is waiting for one, as at
    /// shutdown. Returns whether it did.
    pub fn snapshot_pending(&mut self) -> bool {
        let pending = self.unsnapshotted.is_some();
        if pending {
            self.snapshot_problem = self.snapshot().err();
        }
        pending
    }

    /// Uploads a fresh Catalog Snapshot to every Storage Account this
    /// Instance owns. Fails, naming them, if any could not store it; those
    /// that did keep it.
    pub fn snapshot(&mut self) -> Result<()> {
        self.unsnapshotted = None;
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
            // Only now: a snapshot cut off on its way up is still owed.
            self.catalog.set_snapshot_owed(false)
        } else {
            Err(Error::SnapshotNotStored { accounts: failed })
        }
    }

    /// Records a change to the Catalog by uploading a fresh Catalog
    /// Snapshot. A failure does not undo the change; it is kept for
    /// [`Drive::snapshot_problem`].
    pub(super) fn snapshot_after_change(&mut self) {
        #[cfg(test)]
        let at = self.test_now.unwrap_or_else(Instant::now);
        #[cfg(not(test))]
        let at = Instant::now();
        if self.defer_snapshots {
            // Kept in the Catalog too, so a crash before the snapshot is
            // stored does not forget it is owed (#72).
            if self.unsnapshotted.is_none()
                && let Err(e) = self.catalog.set_snapshot_owed(true)
            {
                self.snapshot_problem = Some(e);
            }
            let first = self.unsnapshotted.map_or(at, |u| u.first);
            self.unsnapshotted = Some(Unsnapshotted { first, latest: at });
        } else {
            self.snapshot_problem = self.snapshot().err();
        }
    }

    /// Picks up a Catalog Snapshot that was owed when the drive was last
    /// open, as after a crash: it is due as if the changes were just made.
    pub(super) fn resume_owed_snapshot(&mut self) -> Result<()> {
        if self.catalog.snapshot_owed()? {
            let now = Instant::now();
            self.unsnapshotted = Some(Unsnapshotted {
                first: now,
                latest: now,
            });
        }
        Ok(())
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
        let login = options.login.clone().settle("", Connect::ExistingOnly)?;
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
            // It is a stored snapshot, though one sealed while owed.
            catalog.set_snapshot_owed(false)?;
            drop(catalog);
            fs::rename(&partial, &catalog_file)?;
            let mut drive = Drive::over(home, Catalog::open(&catalog_file)?, newest.key)?;
            if let Some(uid) = &searched {
                drive.found_at(uid, &login, provider)?;
            }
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
        self.pass_over(found.unreadable, false);
        // A snapshot that will not download is passed over like a corrupt
        // one, unless none could be read at all: then why is worth
        // reporting.
        let mut failure = None;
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
            match snapshot::download(provider, &key, &header) {
                Ok(Some(catalog)) => {
                    return Ok(Some(Restorable {
                        seq: header.seq,
                        locked: header.locked_master_key,
                        key,
                        catalog,
                    }));
                }
                Ok(None) => self.pass_over(1, false),
                Err(e) => {
                    self.pass_over(1, false);
                    failure.get_or_insert(e);
                }
            }
        }
        match failure {
            Some(e) => Err(e.into()),
            None => Ok(None),
        }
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
    use crate::{InitOptions, NewStorageAccount, ReplicationFactor, Takeover};

    /// A drive with one Storage Account and deferred snapshots, and a way
    /// to count the snapshots it has stored.
    fn deferring_drive(tmp: &tempfile::TempDir) -> Drive {
        let mut drive = Drive::init(
            &tmp.path().join("home"),
            &InitOptions {
                passphrase: "pw".into(),
                kdf: KdfCost::Testing,
                replication_factor: ReplicationFactor::new(1).unwrap(),
            },
        )
        .unwrap();
        drive
            .add_storage_account(
                NewStorageAccount::new(
                    "a",
                    Login::LocalDir {
                        path: tmp.path().join("a"),
                    },
                ),
                Takeover::Refuse,
            )
            .unwrap();
        drive.defer_snapshots();
        drive
    }

    fn snapshots_stored(drive: &Drive) -> u64 {
        drive.catalog.snapshots_sealed()
    }

    const SCHEDULE: SnapshotSchedule = SnapshotSchedule {
        quiet: Duration::from_secs(30),
        at_most: Duration::from_secs(300),
    };

    #[test]
    fn a_burst_of_changes_is_one_snapshot_once_they_stop() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut drive = deferring_drive(&tmp);
        let before = snapshots_stored(&drive);
        let t0 = Instant::now();
        for (i, name) in ["/a", "/b", "/c", "/d"].into_iter().enumerate() {
            drive.test_now = Some(t0 + Duration::from_secs(i as u64));
            drive.mkdir(name).unwrap();
        }
        assert_eq!(snapshots_stored(&drive), before);

        let last = t0 + Duration::from_secs(3);
        assert!(!drive.snapshot_if_due(&SCHEDULE, last + Duration::from_secs(29)));
        assert!(drive.snapshot_if_due(&SCHEDULE, last + Duration::from_secs(30)));
        assert_eq!(snapshots_stored(&drive), before + 1);
        // Nothing has changed since.
        assert!(!drive.snapshot_if_due(&SCHEDULE, last + Duration::from_secs(600)));
        assert_eq!(snapshots_stored(&drive), before + 1);
    }

    #[test]
    fn changes_that_never_stop_are_still_snapshotted_every_few_minutes() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut drive = deferring_drive(&tmp);
        let before = snapshots_stored(&drive);
        let t0 = Instant::now();
        let mut stored = 0;
        // A change every 10s for 11 minutes: never 30s quiet.
        for tick in 0..66u64 {
            let now = t0 + Duration::from_secs(tick * 10);
            drive.test_now = Some(now);
            drive.mkdir(&format!("/f{tick}")).unwrap();
            if drive.snapshot_if_due(&SCHEDULE, now) {
                stored += 1;
            }
        }
        assert_eq!(stored, 2);
        assert_eq!(snapshots_stored(&drive), before + 2);
    }

    #[test]
    fn pending_changes_are_snapshotted_on_request_and_only_if_any() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut drive = deferring_drive(&tmp);
        let before = snapshots_stored(&drive);
        assert!(!drive.snapshot_pending());
        drive.mkdir("/x").unwrap();
        assert!(drive.snapshot_pending());
        assert!(!drive.snapshot_pending());
        assert_eq!(snapshots_stored(&drive), before + 1);
    }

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
