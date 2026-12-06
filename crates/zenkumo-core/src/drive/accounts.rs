//! Storage Account management: add, list, edit and remove. Ownership is
//! enforced through each account's Owner Marker: an Instance only ever
//! writes to accounts whose marker names it.

use std::sync::{Arc, Condvar, Mutex, PoisonError};

use super::{Drive, MAX_BLOB_SIZE};
use crate::catalog::{Catalog, StorageAccountRecord};
use crate::crypto::{MasterKey, random_id};
use crate::owner_marker::{self, Owner};
use crate::provider::{Connect, Login, Provider, ProviderError, connect};
use crate::snapshot;
use crate::{Error, Result};

/// A Storage Account to add to the Virtual Drive.
pub struct NewStorageAccount {
    name: String,
    /// `None`: a folder the Drive picks in its own home.
    login: Option<Login>,
    capacity_cap: Option<u64>,
    reserve: u64,
}

impl NewStorageAccount {
    /// No Capacity Cap, and the automatic Reserve, until set.
    pub fn new(name: impl Into<String>, login: Login) -> Self {
        Self {
            name: name.into(),
            login: Some(login),
            capacity_cap: None,
            reserve: 0,
        }
    }

    /// A folder the Drive picks, under `storage/` in its home and named
    /// after the account's uid: always the Instance's to write, and never
    /// moved by a rename.
    pub fn own_folder(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            login: None,
            capacity_cap: None,
            reserve: 0,
        }
    }

    #[must_use]
    pub fn capacity_cap(mut self, bytes: u64) -> Self {
        self.capacity_cap = Some(bytes);
        self
    }

    /// 0 is the automatic Reserve: on a disk, the larger of a tenth of it and
    /// 2 GiB.
    #[must_use]
    pub fn reserve(mut self, bytes: u64) -> Self {
        self.reserve = bytes;
        self
    }
}

/// The Reserve of an account whose own is 0: on a disk of `disk_size`
/// bytes, the larger of a tenth of it and 2 GiB, so Replicas never fill
/// the disk; nothing where the Provider has no disk to fill.
#[must_use]
pub(crate) fn automatic_reserve(disk_size: Option<u64>) -> u64 {
    const FLOOR: u64 = 2 << 30;
    disk_size.map_or(0, |size| (size / 10).max(FLOOR))
}

/// Whether adding a Storage Account owned by another Zenkumo Instance may
/// take it over. Once taken over, the other Instance never writes to it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takeover {
    Refuse,
    Allow,
    /// Take it over, and Purge what another drive left on it (#265).
    Purge,
}

/// Changes to a Storage Account's settings; anything left unset is kept.
#[derive(Default)]
pub struct StorageAccountEdit {
    name: Option<String>,
    login: Option<Login>,
    #[expect(clippy::option_option, reason = "unset, remove the cap, or set it")]
    capacity_cap: Option<Option<u64>>,
    reserve: Option<u64>,
}

impl StorageAccountEdit {
    #[must_use]
    pub fn rename(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Points the account at a new login, such as a moved folder. The new
    /// location must hold this same Storage Account.
    #[must_use]
    pub fn login(mut self, login: Login) -> Self {
        self.login = Some(login);
        self
    }

    /// `None` removes the Capacity Cap.
    #[must_use]
    pub fn capacity_cap(mut self, bytes: Option<u64>) -> Self {
        self.capacity_cap = Some(bytes);
        self
    }

    #[must_use]
    pub fn reserve(mut self, bytes: u64) -> Self {
        self.reserve = Some(bytes);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StorageAccountState {
    Available,
    Full,
    Unavailable,
    TakenOver,
    Lost,
}

/// A Storage Account as `zenkumo account ls` shows it.
#[derive(Debug, Clone)]
pub struct StorageAccountInfo {
    pub name: String,
    pub provider: &'static str,
    pub state: StorageAccountState,
    /// Bytes of Replicas this Virtual Drive stores on the account.
    pub used_bytes: u64,
    pub replicas: u64,
    pub capacity_cap: Option<u64>,
    /// The Reserve in force: the account's own, or the automatic one.
    pub reserve: u64,
    /// `None` means unlimited.
    pub room: Option<u64>,
    /// Where a local-dir account keeps its Replicas.
    pub folder: Option<std::path::PathBuf>,
    /// A Discord account's channels in use, not counting those being
    /// retired; `None` for other providers.
    pub channels: Option<u32>,
}

#[derive(Clone)]
struct Settings {
    name: String,
    login: Login,
    capacity_cap: Option<u64>,
    reserve: u64,
}

#[derive(Clone)]
pub(super) struct StorageAccount {
    pub(super) id: i64,
    uid: String,
    settings: Settings,
    /// Declared permanently gone; nothing is read from or placed on it.
    lost: bool,
    /// `Err` holds why the account's storage could not be reached.
    provider: Result<Arc<dyn Provider>, String>,
    /// Its Owner Marker checks, shared by the uploads that ask at once.
    checks: Arc<OwnerChecks>,
}

/// One account's Owner Marker checks. A check asked for while another is
/// under way waits for the next one to start and shares it: each upload
/// still rests on a check begun after it asked, so a takeover stops the
/// next Chunk, yet uploads at once make one request, not one each. Discord
/// answers a channel's pins about once a second (#295, #296).
#[derive(Default)]
struct OwnerChecks {
    state: Mutex<CheckState>,
    done: Condvar,
}

#[derive(Default)]
struct CheckState {
    /// Checks begun so far.
    begun: u64,
    running: bool,
    /// The last check's number, the Instance it was for, and its answer.
    last: Option<(u64, String, Ownership)>,
}

impl OwnerChecks {
    /// What a check of `instance_id`'s ownership begun after this call
    /// found, running `check` unless one is starting anyway.
    fn shared(&self, instance_id: &str, check: impl FnOnce() -> Ownership) -> Ownership {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = state.begun;
        loop {
            if let Some((number, of, ownership)) = &state.last
                && *number > asked
                && of == instance_id
            {
                return *ownership;
            }
            if !state.running {
                state.running = true;
                state.begun += 1;
                let number = state.begun;
                drop(state);
                let ownership = check();
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.running = false;
                state.last = Some((number, instance_id.to_owned(), ownership));
                drop(state);
                self.done.notify_all();
                return ownership;
            }
            state = self
                .done
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Whose Storage Account this is, according to its Owner Marker, unless
/// it was declared Lost.
#[derive(Clone, Copy)]
pub(super) enum Ownership {
    Ours,
    TakenOver,
    Unavailable,
    /// Declared permanently gone; nothing is read from or written to it.
    Lost,
}

impl StorageAccount {
    pub(super) fn name(&self) -> &str {
        &self.settings.name
    }

    pub(super) fn uid(&self) -> &str {
        &self.uid
    }

    /// Which Provider this account is on, such as `local-dir`.
    pub(super) fn provider_id(&self) -> &'static str {
        self.settings.login.provider()
    }

    pub(super) fn login(&self) -> &Login {
        &self.settings.login
    }

    pub(super) fn provider(&self) -> Result<&dyn Provider, ProviderError> {
        self.provider
            .as_deref()
            .map_err(|why| ProviderError::Unavailable(why.clone()))
    }

    pub(super) fn is_lost(&self) -> bool {
        self.lost
    }

    pub(super) fn ownership(&self, instance_id: &str) -> Ownership {
        if self.is_lost() {
            return Ownership::Lost;
        }
        self.checks.shared(instance_id, || {
            match self.provider().and_then(owner_marker::read) {
                Err(_) => Ownership::Unavailable,
                Ok(owner) if owner.is(instance_id, &self.uid) => Ownership::Ours,
                // A missing or unreadable marker is treated like another
                // Instance's: never write to an account we cannot prove is
                // ours.
                Ok(_) => Ownership::TakenOver,
            }
        })
    }

    /// Whether this Instance may write to the account: its Owner Marker
    /// names us. Reads the marker from the Provider every time, or shares
    /// a read begun since with uploads asking at once.
    pub(super) fn is_ours(&self, instance_id: &str) -> bool {
        matches!(self.ownership(instance_id), Ownership::Ours)
    }

    /// Room right now: the Provider's free space is read live, never cached.
    pub(super) fn live_room(&self, used: u64) -> LiveRoom {
        let space = self.provider().and_then(|p| {
            let reserve = self.reserve()?;
            Ok((p.free_space()?, reserve))
        });
        match space {
            Ok((free_space, reserve)) => LiveRoom {
                room: room(self.settings.capacity_cap, used, free_space, reserve),
                unreadable: None,
            },
            // An account that cannot report its free space takes nothing.
            Err(e) => LiveRoom {
                room: Some(0),
                unreadable: Some(e),
            },
        }
    }

    /// The Reserve in force: the account's own, or else the automatic one
    /// for its Provider's disk.
    fn reserve(&self) -> Result<u64, ProviderError> {
        if self.settings.reserve > 0 {
            return Ok(self.settings.reserve);
        }
        Ok(automatic_reserve(self.provider()?.disk_size()?))
    }

    fn folder(&self) -> Option<std::path::PathBuf> {
        match &self.settings.login {
            Login::LocalDir { path } => Some(path.clone()),
            _ => None,
        }
    }
}

/// Room: the lesser of what the Capacity Cap still allows and the Provider's
/// free space minus the Reserve. A missing term is ignored; with neither,
/// the account is unlimited (`None`).
fn room(
    capacity_cap: Option<u64>,
    used: u64,
    free_space: Option<u64>,
    reserve: u64,
) -> Option<u64> {
    let under_cap = capacity_cap.map(|cap| cap.saturating_sub(used));
    let above_reserve = free_space.map(|free| free.saturating_sub(reserve));
    match (under_cap, above_reserve) {
        (Some(cap), Some(free)) => Some(cap.min(free)),
        (cap, free) => cap.or(free),
    }
}

/// An account is Full once its Room cannot hold a whole Chunk, so a Full
/// account never takes a new Replica.
pub(super) fn is_full(room: Option<u64>) -> bool {
    room.is_some_and(|room| room < MAX_BLOB_SIZE)
}

fn record(id: i64, uid: &str, settings: &Settings, key: &MasterKey) -> StorageAccountRecord {
    let login = serde_json::to_vec(&settings.login).expect("a Login always serialises");
    StorageAccountRecord {
        id,
        uid: uid.to_owned(),
        name: settings.name.clone(),
        provider: settings.login.provider().to_owned(),
        sealed_login: key.seal_login(uid, &login),
        capacity_cap: settings.capacity_cap,
        reserve: settings.reserve,
        lost: false,
    }
}

/// Loads every Storage Account from the Catalog. An account whose storage
/// cannot be reached is still loaded, as Unavailable.
pub(super) fn load(catalog: &Catalog, key: &MasterKey) -> Result<Vec<Arc<StorageAccount>>> {
    catalog
        .storage_accounts()?
        .into_iter()
        .map(|r| {
            let login: Login = serde_json::from_slice(&key.open_login(&r.uid, &r.sealed_login)?)
                .map_err(|e| Error::CorruptCatalog(format!("Storage Account {}: {e}", r.name)))?;
            let provider = connect(&login, Connect::ExistingOnly)
                .map(Arc::from)
                .map_err(|e| e.to_string());
            Ok(Arc::new(StorageAccount {
                id: r.id,
                uid: r.uid,
                settings: Settings {
                    name: r.name,
                    login,
                    capacity_cap: r.capacity_cap,
                    reserve: r.reserve,
                },
                lost: r.lost,
                checks: Arc::default(),
                provider,
            }))
        })
        .collect()
}

/// Whether `provider` holds a Catalog Snapshot, readable or not: another
/// drive's, on an account another Instance owns.
fn holds_a_snapshot(provider: &dyn Provider) -> Result<bool> {
    let found = snapshot::find(provider)?;
    Ok(!found.headers.is_empty() || found.unreadable > 0)
}

impl Drive {
    /// Adds a Storage Account and writes its Owner Marker. An account owned
    /// by another Zenkumo Instance is refused unless `takeover` allows it.
    pub fn add_storage_account(
        &mut self,
        account: NewStorageAccount,
        takeover: Takeover,
    ) -> Result<()> {
        if self.storage_account_named(&account.name).is_some() {
            return Err(Error::StorageAccountExists(account.name));
        }
        let uid = random_id();
        let login = match account.login {
            Some(login) => login,
            None => Login::LocalDir {
                path: self.home.join("storage").join(&uid),
            },
        }
        .settle(&account.name, Connect::CreateIfMissing)?;
        let provider = connect(&login, Connect::CreateIfMissing)?;
        match owner_marker::read(&*provider)? {
            Owner::Nobody => {}
            Owner::Instance {
                instance_id,
                account_uid,
            } if instance_id == self.instance_id => {
                if let Some(existing) = self.accounts.iter().find(|a| a.uid == account_uid) {
                    return Err(Error::StorageAccountAlreadyAdded {
                        name: account.name,
                        existing: existing.settings.name.clone(),
                    });
                }
                // Left behind by an earlier add that never reached the
                // Catalog: the account is ours to reuse.
            }
            _ if takeover != Takeover::Refuse => {}
            _ => {
                return Err(Error::OwnedByAnotherInstance {
                    name: account.name,
                    holds_another_drive: holds_a_snapshot(&*provider)?,
                });
            }
        }
        owner_marker::write(&*provider, &self.instance_id, &uid)?;
        // Narrows the window in which two Instances add the same fresh
        // account at once: whoever wrote last owns it, and the other notices.
        if !owner_marker::read(&*provider)?.is(&self.instance_id, &uid) {
            return Err(Error::OwnedByAnotherInstance {
                name: account.name,
                holds_another_drive: false,
            });
        }
        // A previous owner's Catalog Snapshots would otherwise be found by a
        // restore from this account, newer than ours.
        snapshot::remove_all(&*provider)?;
        let settings = Settings {
            name: account.name,
            login,
            capacity_cap: account.capacity_cap,
            reserve: account.reserve,
        };
        let id = self
            .catalog
            .add_storage_account(&record(0, &uid, &settings, &self.key))?;
        self.accounts.push(Arc::new(StorageAccount {
            id,
            uid,
            settings,
            lost: false,
            provider: Ok(Arc::from(provider)),
            checks: Arc::default(),
        }));
        if takeover == Takeover::Purge {
            self.ask_purge(id)?;
        }
        self.snapshot_after_change();
        Ok(())
    }

    /// Tries again to reach each Storage Account whose storage could not
    /// be reached when the drive was opened. Returns how many now can be.
    pub fn reconnect_unavailable(&mut self) -> u64 {
        let mut back = 0;
        for account in &mut self.accounts {
            if account.lost || account.provider.is_ok() {
                continue;
            }
            if let Ok(provider) = connect(&account.settings.login, Connect::ExistingOnly) {
                Arc::make_mut(account).provider = Ok(Arc::from(provider));
                back += 1;
            }
        }
        back
    }

    /// Every Storage Account, in the order they were added.
    pub fn storage_accounts(&self) -> Result<Vec<StorageAccountInfo>> {
        self.accounts
            .iter()
            .map(|a| {
                let usage = self.catalog.storage_account_usage(a.id)?;
                let ownership = a.ownership(&self.instance_id);
                let LiveRoom { room, unreadable } = match ownership {
                    Ownership::Lost => LiveRoom {
                        room: Some(0),
                        unreadable: None,
                    },
                    _ => a.live_room(usage.bytes),
                };
                let state = match ownership {
                    Ownership::Lost => StorageAccountState::Lost,
                    Ownership::TakenOver => StorageAccountState::TakenOver,
                    Ownership::Unavailable => StorageAccountState::Unavailable,
                    Ownership::Ours if unreadable.is_some() => StorageAccountState::Unavailable,
                    Ownership::Ours if is_full(room) => StorageAccountState::Full,
                    Ownership::Ours => StorageAccountState::Available,
                };
                Ok(StorageAccountInfo {
                    name: a.settings.name.clone(),
                    provider: a.settings.login.provider(),
                    state,
                    used_bytes: usage.bytes,
                    replicas: usage.replicas,
                    capacity_cap: a.settings.capacity_cap,
                    reserve: a.reserve().unwrap_or(a.settings.reserve),
                    room,
                    folder: a.folder(),
                    channels: a.provider.as_ref().ok().and_then(|p| p.channel_count()),
                })
            })
            .collect()
    }

    pub fn edit_storage_account(&mut self, name: &str, edit: StorageAccountEdit) -> Result<()> {
        let index = self.storage_account_index(name)?;
        if let Some(new_name) = &edit.name
            && new_name != name
            && self.storage_account_named(new_name).is_some()
        {
            return Err(Error::StorageAccountExists(new_name.clone()));
        }
        let account = &self.accounts[index];
        let mut settings = account.settings.clone();
        let mut provider = None;
        if let Some(login) = edit.login {
            let login = login
                .settle(edit.name.as_deref().unwrap_or(name), Connect::ExistingOnly)?
                .keeping_category(&account.settings.login);
            let new = connect(&login, Connect::ExistingOnly)?;
            if !owner_marker::read(&*new)?.is(&self.instance_id, &account.uid) {
                return Err(Error::NotThisStorageAccount(name.to_owned()));
            }
            settings.login = login;
            provider = Some(new);
        }
        if let Some(new_name) = edit.name {
            settings.name = new_name;
        }
        if let Some(cap) = edit.capacity_cap {
            settings.capacity_cap = cap;
        }
        if let Some(reserve) = edit.reserve {
            settings.reserve = reserve;
        }
        self.catalog.update_storage_account(&record(
            account.id,
            &account.uid,
            &settings,
            &self.key,
        ))?;
        let account = Arc::make_mut(&mut self.accounts[index]);
        account.settings = settings;
        if let Some(provider) = provider {
            account.provider = Ok(Arc::from(provider));
        }
        self.snapshot_after_change();
        Ok(())
    }

    /// Stores `login` as the login of the account at `index`, and reaches
    /// it with that from now on.
    pub(super) fn relogin(&mut self, index: usize, login: Login) -> Result<()> {
        let provider = connect(&login, Connect::ExistingOnly)?;
        let account = Arc::make_mut(&mut self.accounts[index]);
        account.settings.login = login;
        self.catalog.update_storage_account(&record(
            account.id,
            &account.uid,
            &account.settings,
            &self.key,
        ))?;
        account.provider = Ok(Arc::from(provider));
        self.snapshot_after_change();
        Ok(())
    }

    /// Points the Storage Account with `uid` at `login`, where a restore
    /// just found it: its Owner Marker says it is that account, wherever
    /// the Catalog last saw it, as when a disk is mounted elsewhere on a
    /// new machine.
    pub(super) fn found_at(
        &mut self,
        uid: &str,
        login: &Login,
        provider: Box<dyn Provider>,
    ) -> Result<()> {
        let Some(account) = self.accounts.iter_mut().find(|a| a.uid == uid) else {
            return Ok(());
        };
        let account = Arc::make_mut(account);
        let kept = login.clone().keeping_category(&account.settings.login);
        if account.settings.login == kept {
            return Ok(());
        }
        // Found by its home channel alone, a Discord account keeps its
        // category.
        let provider = if kept == *login {
            provider
        } else {
            connect(&kept, Connect::ExistingOnly)?
        };
        account.settings.login = kept;
        self.catalog.update_storage_account(&record(
            account.id,
            &account.uid,
            &account.settings,
            &self.key,
        ))?;
        account.provider = Ok(Arc::from(provider));
        Ok(())
    }

    /// Declares a Storage Account permanently gone. Its Replicas stop
    /// counting at once, so its Chunks may become Under-replicated until
    /// Repair runs. This cannot be undone.
    pub fn mark_storage_account_lost(&mut self, name: &str) -> Result<()> {
        let index = self.storage_account_index(name)?;
        self.catalog.mark_lost(self.accounts[index].id)?;
        Arc::make_mut(&mut self.accounts[index]).lost = true;
        self.snapshot_after_change();
        Ok(())
    }

    fn storage_account_named(&self, name: &str) -> Option<usize> {
        self.accounts.iter().position(|a| a.settings.name == name)
    }

    pub(super) fn storage_account_index(&self, name: &str) -> Result<usize> {
        self.storage_account_named(name)
            .ok_or_else(|| Error::UnknownStorageAccount(name.to_owned()))
    }
}

/// A Storage Account's Room as just read from its Provider.
pub(super) struct LiveRoom {
    /// `None` means unlimited.
    pub(super) room: Option<u64>,
    /// Why the Provider's free space could not be read, in which case the
    /// account takes nothing.
    pub(super) unreadable: Option<ProviderError>,
}

#[cfg(test)]
mod tests {
    use super::{automatic_reserve, room};

    const NONE: Option<u64> = None;

    #[test]
    fn the_automatic_reserve_is_a_tenth_of_the_disk_but_at_least_2_gib() {
        const GIB: u64 = 1 << 30;
        assert_eq!(automatic_reserve(Some(1000 * GIB)), 100 * GIB);
        assert_eq!(automatic_reserve(Some(8 * GIB)), 2 * GIB);
        assert_eq!(automatic_reserve(Some(20 * GIB)), 2 * GIB);
        assert_eq!(automatic_reserve(None), 0, "no disk, as on Discord");
    }

    #[test]
    fn room_for_every_combination_of_cap_free_space_and_reserve() {
        // (capacity cap, used by Zenkumo, Provider free space, reserve) -> Room
        let cases = [
            // Neither a cap nor a free-space figure: unlimited, whatever the Reserve.
            ((NONE, 500, NONE, 0), NONE),
            ((NONE, 500, NONE, 100), NONE),
            // Only a cap: cap minus usage; the Reserve has nothing to apply to.
            ((Some(1000), 300, NONE, 0), Some(700)),
            ((Some(1000), 300, NONE, 100), Some(700)),
            ((Some(1000), 1300, NONE, 0), Some(0)),
            // Only free space: free space minus Reserve.
            ((NONE, 300, Some(2000), 0), Some(2000)),
            ((NONE, 300, Some(2000), 500), Some(1500)),
            ((NONE, 300, Some(400), 500), Some(0)),
            // Both: the lesser.
            ((Some(1000), 300, Some(2000), 500), Some(700)),
            ((Some(1000), 300, Some(900), 500), Some(400)),
            ((Some(1000), 300, Some(1000), 0), Some(700)),
            ((Some(5000), 0, Some(1000), 0), Some(1000)),
            ((Some(1000), 1300, Some(9000), 0), Some(0)),
        ];
        for ((cap, used, free, reserve), expected) in cases {
            assert_eq!(
                room(cap, used, free, reserve),
                expected,
                "cap {cap:?}, used {used}, free {free:?}, reserve {reserve}"
            );
        }
    }
}
