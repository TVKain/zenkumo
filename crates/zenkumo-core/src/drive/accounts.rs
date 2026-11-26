//! Storage Account management: add, list, edit and remove. Ownership is
//! enforced through each account's Owner Marker: an Instance only ever
//! writes to accounts whose marker names it.

use super::Drive;
use crate::catalog::{Catalog, StorageAccountRecord};
use crate::crypto::{MasterKey, random_id};
use crate::owner_marker::{self, Owner};
use crate::provider::{Connect, Login, Provider, ProviderError, connect};
use crate::{Error, Result};

/// A Storage Account to add to the Virtual Drive.
pub struct NewStorageAccount {
    name: String,
    login: Login,
    capacity_cap: Option<u64>,
    reserve: u64,
}

impl NewStorageAccount {
    /// No Capacity Cap and no Reserve, until set.
    pub fn new(name: impl Into<String>, login: Login) -> Self {
        Self {
            name: name.into(),
            login,
            capacity_cap: None,
            reserve: 0,
        }
    }

    #[must_use]
    pub fn capacity_cap(mut self, bytes: u64) -> Self {
        self.capacity_cap = Some(bytes);
        self
    }

    #[must_use]
    pub fn reserve(mut self, bytes: u64) -> Self {
        self.reserve = bytes;
        self
    }
}

/// Whether adding a Storage Account owned by another Zenkumo Instance may
/// take it over. Taking over locks the other Instance out of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takeover {
    Refuse,
    Allow,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountState {
    Available,
    Full,
    Unavailable,
    TakenOver,
}

/// A Storage Account as `zenkumo account ls` shows it.
#[derive(Debug, Clone)]
pub struct StorageAccountInfo {
    pub name: String,
    pub provider: &'static str,
    pub state: AccountState,
    /// Bytes of Replicas this Virtual Drive stores on the account.
    pub used_bytes: u64,
    pub replicas: u64,
    pub capacity_cap: Option<u64>,
    pub reserve: u64,
    /// `None` means unlimited.
    pub room: Option<u64>,
}

#[derive(Clone)]
struct Settings {
    name: String,
    login: Login,
    capacity_cap: Option<u64>,
    reserve: u64,
}

pub(super) struct StorageAccount {
    pub(super) id: i64,
    uid: String,
    settings: Settings,
    /// `Err` holds why the account's storage could not be reached.
    provider: Result<Box<dyn Provider>, String>,
}

/// Whose Storage Account this is, according to its Owner Marker.
pub(super) enum Ownership {
    Ours,
    TakenOver,
    Unreachable,
}

impl StorageAccount {
    pub(super) fn provider(&self) -> Result<&dyn Provider, ProviderError> {
        self.provider
            .as_deref()
            .map_err(|why| ProviderError::Unreachable(why.clone()))
    }

    pub(super) fn ownership(&self, instance_id: &str) -> Ownership {
        match self.provider().and_then(owner_marker::read) {
            Err(_) => Ownership::Unreachable,
            Ok(owner) if owner.is(instance_id, &self.uid) => Ownership::Ours,
            // A missing or unreadable marker is treated like another
            // Instance's: never write to an account we cannot prove is ours.
            Ok(_) => Ownership::TakenOver,
        }
    }

    /// How many more bytes may be placed here; `None` means unlimited.
    pub(super) fn room(&self, used: u64) -> Option<u64> {
        self.settings
            .capacity_cap
            .map(|cap| cap.saturating_sub(used))
    }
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
    }
}

/// Loads every Storage Account from the Catalog. An account whose storage
/// cannot be reached is still loaded, as Unavailable.
pub(super) fn load(catalog: &Catalog, key: &MasterKey) -> Result<Vec<StorageAccount>> {
    catalog
        .storage_accounts()?
        .into_iter()
        .map(|r| {
            let login: Login = serde_json::from_slice(&key.open_login(&r.uid, &r.sealed_login)?)
                .map_err(|e| Error::CorruptCatalog(format!("Storage Account {}: {e}", r.name)))?;
            let provider = connect(&login, Connect::ExistingOnly).map_err(|e| e.to_string());
            Ok(StorageAccount {
                id: r.id,
                uid: r.uid,
                settings: Settings {
                    name: r.name,
                    login,
                    capacity_cap: r.capacity_cap,
                    reserve: r.reserve,
                },
                provider,
            })
        })
        .collect()
}

impl Drive {
    /// Adds a Storage Account and writes its Owner Marker. An account owned
    /// by another Zenkumo Instance is refused unless `takeover` allows it.
    pub fn add_storage_account(
        &mut self,
        account: NewStorageAccount,
        takeover: Takeover,
    ) -> Result<()> {
        if self.account_named(&account.name).is_some() {
            return Err(Error::StorageAccountExists(account.name));
        }
        let login = account.login.absolutise()?;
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
            _ if takeover == Takeover::Allow => {}
            _ => return Err(Error::OwnedByAnotherInstance(account.name)),
        }
        let uid = random_id();
        owner_marker::write(&*provider, &self.instance_id, &uid)?;
        let settings = Settings {
            name: account.name,
            login,
            capacity_cap: account.capacity_cap,
            reserve: account.reserve,
        };
        let id = self
            .catalog
            .add_storage_account(&record(0, &uid, &settings, &self.key))?;
        self.accounts.push(StorageAccount {
            id,
            uid,
            settings,
            provider: Ok(provider),
        });
        Ok(())
    }

    /// Every Storage Account, in the order they were added.
    pub fn storage_accounts(&self) -> Result<Vec<StorageAccountInfo>> {
        self.accounts
            .iter()
            .map(|a| {
                let usage = self.catalog.storage_account_usage(a.id)?;
                let room = a.room(usage.bytes);
                let state = match a.ownership(&self.instance_id) {
                    Ownership::Unreachable => AccountState::Unavailable,
                    Ownership::TakenOver => AccountState::TakenOver,
                    Ownership::Ours if room == Some(0) => AccountState::Full,
                    Ownership::Ours => AccountState::Available,
                };
                Ok(StorageAccountInfo {
                    name: a.settings.name.clone(),
                    provider: a.settings.login.provider(),
                    state,
                    used_bytes: usage.bytes,
                    replicas: usage.replicas,
                    capacity_cap: a.settings.capacity_cap,
                    reserve: a.settings.reserve,
                    room,
                })
            })
            .collect()
    }

    pub fn edit_storage_account(&mut self, name: &str, edit: StorageAccountEdit) -> Result<()> {
        let index = self.account_index(name)?;
        if let Some(new_name) = &edit.name
            && new_name != name
            && self.account_named(new_name).is_some()
        {
            return Err(Error::StorageAccountExists(new_name.clone()));
        }
        let account = &self.accounts[index];
        let mut settings = account.settings.clone();
        let mut provider = None;
        if let Some(login) = edit.login {
            let login = login.absolutise()?;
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
        let account = &mut self.accounts[index];
        account.settings = settings;
        if let Some(provider) = provider {
            account.provider = Ok(provider);
        }
        Ok(())
    }

    /// Removes a Storage Account that holds no Replicas, deleting its Owner
    /// Marker if it is still ours.
    pub fn remove_storage_account(&mut self, name: &str) -> Result<()> {
        let index = self.account_index(name)?;
        let id = self.accounts[index].id;
        let replicas = self.catalog.storage_account_usage(id)?.replicas;
        if replicas > 0 {
            return Err(Error::StorageAccountHoldsReplicas {
                name: name.to_owned(),
                replicas,
            });
        }
        self.collect_garbage();
        let account = &self.accounts[index];
        if let Ownership::Ours = account.ownership(&self.instance_id) {
            owner_marker::remove(account.provider()?)?;
        }
        self.catalog.remove_storage_account(id)?;
        self.accounts.remove(index);
        Ok(())
    }

    fn account_named(&self, name: &str) -> Option<usize> {
        self.accounts.iter().position(|a| a.settings.name == name)
    }

    fn account_index(&self, name: &str) -> Result<usize> {
        self.account_named(name)
            .ok_or_else(|| Error::UnknownStorageAccount(name.to_owned()))
    }
}
