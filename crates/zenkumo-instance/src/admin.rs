//! Administering the Virtual Drive: the commands that change its settings,
//! Storage Accounts and Passphrase, or check and fix its Replicas.
//!
//! A Device sends an [`Admin`] request to the Instance, which runs it with
//! [`run`]; the CLI runs the very same [`run`] on a drive at hand. So a
//! command gives the same result either way (#52). What the user has to
//! enter, such as a Storage Account's login, is asked for on the Device and
//! travels only to the Instance.

use serde::{Deserialize, Serialize};
use zenkumo_core::{
    Drive, Error, Login, NewStorageAccount, Removal, RemovalReport, RepairReport,
    ReplicationFactor, ScrubReport, StorageAccountEdit, StorageAccountState, Takeover,
};

/// An administration command.
#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case")]
pub enum Admin {
    Snapshot,
    ReplicationFactor,
    SetReplicationFactor {
        factor: ReplicationFactor,
    },
    ChangePassphrase {
        passphrase: String,
    },
    AddAccount {
        name: String,
        login: Login,
        cap: Option<u64>,
        reserve: u64,
        take_over: bool,
    },
    Accounts,
    EditAccount {
        name: String,
        new_name: Option<String>,
        login: Option<Login>,
        cap: CapEdit,
        reserve: Option<u64>,
    },
    RemoveAccount {
        name: String,
        force: bool,
    },
    MarkLost {
        name: String,
    },
    Scrub,
    Repair,
}

/// What an edit does to a Storage Account's Capacity Cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapEdit {
    Keep,
    Remove,
    Set(u64),
}

/// What an administration command did.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "done", rename_all = "kebab-case")]
pub enum Done {
    /// It changed what it was asked to, and has nothing to report.
    Changed,
    Snapshot,
    PassphraseChanged,
    ReplicationFactor {
        factor: ReplicationFactor,
    },
    Accounts {
        accounts: Vec<Account>,
    },
    Removed {
        name: String,
        report: RemovalReport,
    },
    MarkedLost {
        name: String,
        under_replicated_files: u64,
    },
    Scrubbed {
        report: ScrubReport,
    },
    Repaired {
        report: RepairReport,
    },
}

/// A Storage Account as `zenkumo account ls` shows it.
#[derive(Debug, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub provider: String,
    pub state: StorageAccountState,
    pub used_bytes: u64,
    pub replicas: u64,
    pub reserve: u64,
    /// `None` means unlimited.
    pub room: Option<u64>,
}

/// Why an administration command failed, with what the user can do about
/// it.
#[derive(Debug, thiserror::Error)]
#[error("{error}{hint}")]
pub struct Failed {
    pub error: Error,
    hint: &'static str,
}

impl From<Error> for Failed {
    fn from(error: Error) -> Failed {
        let hint = match error {
            Error::OwnedByAnotherInstance(_) => {
                "; pass --take-over if it should use this one instead"
            }
            Error::NoRoomToDrain { .. } | Error::StorageAccountHasGarbage { .. } => {
                ", or pass --force to remove it anyway"
            }
            _ => "",
        };
        Failed { error, hint }
    }
}

/// Runs `admin` on `drive`.
pub fn run(drive: &mut Drive, admin: Admin) -> Result<Done, Failed> {
    Ok(match admin {
        Admin::Snapshot => {
            drive.snapshot()?;
            Done::Snapshot
        }
        Admin::ReplicationFactor => Done::ReplicationFactor {
            factor: drive.replication_factor()?,
        },
        Admin::SetReplicationFactor { factor } => {
            drive.set_replication_factor(factor)?;
            Done::Changed
        }
        Admin::ChangePassphrase { passphrase } => {
            drive.change_passphrase(&passphrase)?;
            Done::PassphraseChanged
        }
        Admin::AddAccount {
            name,
            login,
            cap,
            reserve,
            take_over,
        } => {
            let mut account = NewStorageAccount::new(name, login).reserve(reserve);
            if let Some(cap) = cap {
                account = account.capacity_cap(cap);
            }
            let takeover = if take_over {
                Takeover::Allow
            } else {
                Takeover::Refuse
            };
            drive.add_storage_account(account, takeover)?;
            Done::Changed
        }
        Admin::Accounts => Done::Accounts {
            accounts: drive
                .storage_accounts()?
                .into_iter()
                .map(|a| Account {
                    name: a.name,
                    provider: a.provider.to_owned(),
                    state: a.state,
                    used_bytes: a.used_bytes,
                    replicas: a.replicas,
                    reserve: a.reserve,
                    room: a.room,
                })
                .collect(),
        },
        Admin::EditAccount {
            name,
            new_name,
            login,
            cap,
            reserve,
        } => {
            let mut edit = StorageAccountEdit::default();
            if let Some(new_name) = new_name {
                edit = edit.rename(new_name);
            }
            if let Some(login) = login {
                edit = edit.login(login);
            }
            match cap {
                CapEdit::Keep => {}
                CapEdit::Remove => edit = edit.capacity_cap(None),
                CapEdit::Set(bytes) => edit = edit.capacity_cap(Some(bytes)),
            }
            if let Some(reserve) = reserve {
                edit = edit.reserve(reserve);
            }
            drive.edit_storage_account(&name, edit)?;
            Done::Changed
        }
        Admin::RemoveAccount { name, force } => {
            let removal = if force {
                Removal::Force
            } else {
                Removal::Drain
            };
            let report = drive.remove_storage_account(&name, removal)?;
            Done::Removed { name, report }
        }
        Admin::MarkLost { name } => {
            drive.mark_storage_account_lost(&name)?;
            Done::MarkedLost {
                under_replicated_files: drive.under_replicated_files()?,
                name,
            }
        }
        Admin::Scrub => Done::Scrubbed {
            report: drive.scrub()?,
        },
        Admin::Repair => Done::Repaired {
            report: drive.repair()?,
        },
    })
}
